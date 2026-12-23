//! A session's sub-sessions in the sessions list, as someone uses them against the stand-in box: a
//! row says nothing of them at rest; under the pointer or the keyboard an arrow takes its mark's
//! place and unfolds them, without opening the session or moving a word. Folded, its own dot says
//! what goes on under it. Clicks, moves and keys go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px, size};
use kuvo::sidebar::Line;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const MINUTE: f64 = 60_000.;
const LEAD: &str = "ses_webhook";
const ROW: &str = "session-project-ses_webhook";
const ARROW: &str = "session-project:ses_webhook-fold";

/// The webhook test's session with a subagent, a side chat and a session it started; a chat with one.
fn sample() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // (The list of all your computers: the only one with what a session started under it.)
    stand_in.share_setup_lists();
    let ago = |minutes: f64| NOW - minutes * MINUTE;
    stand_in.add_sub_session(LEAD, "ses_retry", "Sign the retries", ago(60.), json!({}));
    stand_in.add_sub_session(LEAD, "ses_side", "Why a queue?", ago(80.), json!({ "kind": "hidden", "sideOf": LEAD }));
    stand_in.add_sub_session(LEAD, "ses_load", "Write the load test", ago(90.), json!({}));
    stand_in.add_sub_session("ses_recipes", "ses_lasagne", "Compare two recipes", ago(200.), json!({}));
    stand_in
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
    cx.simulate_resize(size(px(1280.), px(2000.)));
    read(&workspace, cx);
    (workspace, cx)
}

fn read(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn at(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"))
}

fn point_at(cx: &mut VisualTestContext, selector: &str) {
    let to = at(cx, selector).center();
    cx.simulate_mouse_move(to, None, Modifiers::default());
    cx.run_until_parked();
}

fn point_away(cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(point(px(1270.), px(1990.)), None, Modifiers::default());
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    point_at(cx, selector);
    let to = at(cx, selector).center();
    cx.simulate_click(to, Modifiers::default());
    cx.run_until_parked();
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

/// Whether the arrow's tooltip reads `words`.
fn says(cx: &mut VisualTestContext, selector: &str, words: &str) -> bool {
    point_at(cx, selector);
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    let said = shown(cx, &format!("tooltip-{words}"));
    point_away(cx);
    said
}

/// The sub-sessions listed now, by id, with "all" where "Show all" is.
fn subs(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    workspace.read_with(cx, |workspace, cx| kuvo::sidebar::lines(workspace, cx)).into_iter().filter_map(|line| match line {
        Line::Session { id, section: "sub", .. } => Some(id),
        Line::AllSubs(_) => Some("all".into()),
        _ => None,
    }).collect()
}

fn opened(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned))
}

fn walked(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.walked().map(str::to_owned))
}

fn walk_to(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, key: &str) {
    for _ in 0..100 {
        if walked(workspace, cx).as_deref() == Some(key) {
            return;
        }
        workspace.update_in(cx, |workspace, window, cx| workspace.walk(1, window, cx));
        cx.run_until_parked();
    }
    panic!("the keyboard never reached {key}");
}

#[gpui::test]
fn the_arrow_shows_under_the_pointer_and_unfolds_without_opening(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    let words = format!("session-when-project-{LEAD}");
    assert!(!shown(cx, ARROW) && subs(&workspace, cx).is_empty(), "nothing of them at rest");
    let (row, below) = (at(cx, ROW), at(cx, "session-project-ses_limits"));
    assert!(shown(cx, &words));

    point_at(cx, ROW);
    let arrow = at(cx, ARROW);
    assert_eq!((arrow.size.width, arrow.size.height), (px(24.), px(24.)), "as easy to press as Pin");
    // Centred where a dot or a pin sits: its 14 px place, after the row's edge and 8 px of room.
    assert_eq!(arrow.center().x - row.left(), px(16.));
    assert_eq!((at(cx, ROW), at(cx, "session-project-ses_limits")), (row, below), "nothing moves");
    // None on a session with no sub-sessions.
    point_at(cx, "session-project-ses_limits");
    assert!(!shown(cx, "session-project:ses_limits-fold") && !shown(cx, ARROW));

    point_at(cx, ROW);
    assert!(says(cx, ARROW, "Show 3 sub-sessions"));
    point_at(cx, ROW);
    click(cx, ARROW);
    assert_eq!(subs(&workspace, cx), ["ses_retry", "ses_side", "ses_load"], "a side chat too, the newest first");
    assert_eq!(opened(&workspace, cx), None, "the session didn't open");
    let sub = at(cx, "session-sub-ses_retry");
    assert_eq!(sub.left() - row.left(), px(16.), "a step in");
    // Unfolded, the arrow rests, and folds them away again.
    point_away(cx);
    assert!(says(cx, ARROW, "Hide 3 sub-sessions"));
    click(cx, ARROW);
    assert!(subs(&workspace, cx).is_empty());
    point_away(cx);
    assert!(!shown(cx, ARROW));
}

#[gpui::test]
fn the_open_sessions_row_keeps_its_arrow_and_opening_never_unfolds(cx: &mut TestAppContext) {
    let stand_in = sample();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, ROW);
    point_away(cx);
    assert_eq!(opened(&workspace, cx).as_deref(), Some(LEAD));
    assert!(shown(cx, ARROW) && subs(&workspace, cx).is_empty());
    // With a pin there, the pin rests and the arrow is back under the pointer.
    stand_in.set_facts(LEAD, |facts| facts["pinned"] = json!(true));
    read(&workspace, cx);
    assert!(!shown(cx, ARROW));
    point_at(cx, ROW);
    assert!(shown(cx, ARROW));
}

#[gpui::test]
fn the_keyboard_unfolds_folds_and_goes_up(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    let lead = format!("session-project:{LEAD}");
    walk_to(&workspace, cx, &lead);
    assert!(shown(cx, ARROW), "reached with the keyboard");
    press(cx, "right");
    assert_eq!(subs(&workspace, cx).len(), 3);
    assert_eq!(walked(&workspace, cx).as_deref(), Some(lead.as_str()));
    press(cx, "down down");
    assert_eq!(walked(&workspace, cx).as_deref(), Some("session-sub:ses_side"));
    // Up to its session, then folded; again, it stays folded.
    press(cx, "left");
    assert_eq!((walked(&workspace, cx).as_deref(), subs(&workspace, cx).len()), (Some(lead.as_str()), 3));
    press(cx, "left");
    assert!(subs(&workspace, cx).is_empty());
    press(cx, "left");
    assert_eq!(walked(&workspace, cx).as_deref(), Some(lead.as_str()));
    // Folded with the pointer while the keyboard is on one: it goes to the session.
    press(cx, "right down");
    click(cx, ARROW);
    assert_eq!((walked(&workspace, cx).as_deref(), subs(&workspace, cx).len()), (Some(lead.as_str()), 0));
    // The same keys fold a project.
    let project = workspace.read_with(cx, |workspace, _| workspace.listing().facts(LEAD).unwrap().project.clone().unwrap());
    workspace.update_in(cx, |workspace, _, cx| workspace.toggle_project(&project, cx));
    walk_to(&workspace, cx, &format!("project:{project}"));
    press(cx, "right");
    assert!(shown(cx, ROW));
    press(cx, "left");
    assert!(!shown(cx, ROW));
}

/// The folded row says what goes on under it, the strongest first, and stays folded; its arrow says
/// it too. Unfolded, each sub-session has its own.
#[gpui::test]
fn a_folded_row_has_its_sub_sessions_dot(cx: &mut TestAppContext) {
    let stand_in = sample();
    let (workspace, cx) = open(cx, stand_in.clone());
    let say = |cx: &mut VisualTestContext, id: &str, key: &str, value: Value| {
        stand_in.set_facts(id, |facts| facts[key] = value);
        read(&workspace, cx);
    };
    let marks = |cx: &mut VisualTestContext| ["NeedsYou", "AtWork", "New"].map(|mark| shown(cx, &format!("under-{mark}-{LEAD}")));
    assert_eq!(marks(cx), [false; 3]);
    say(cx, "ses_load", "unread", json!(NOW - MINUTE));
    assert_eq!(marks(cx), [false, false, true]);
    say(cx, "ses_retry", "running", json!(true));
    assert_eq!(marks(cx), [false, true, false]);
    say(cx, "ses_side", "asked", json!(NOW - MINUTE));
    assert_eq!(marks(cx), [true, false, false]);
    assert!(subs(&workspace, cx).is_empty(), "still folded");
    point_at(cx, ROW);
    assert!(says(cx, ARROW, "Show 3 sub-sessions · A sub-session is waiting on you"));

    workspace.update_in(cx, |workspace, _, cx| workspace.toggle_subs(LEAD, cx));
    cx.run_until_parked();
    assert_eq!(subs(&workspace, cx), ["ses_side", "ses_retry", "ses_load"], "waiting, at work, then the newest");
    assert_eq!(marks(cx), [false; 3], "said by their own rows now");
    assert!(shown(cx, "at-work-sub-ses_retry"));
    // Only holding a command it left running isn't being at work (#5606).
    say(cx, "ses_retry", "atWork", json!(false));
    assert!(!shown(cx, "at-work-sub-ses_retry"));
}

/// Opened from elsewhere, a sub-session's session unfolds, so its row shows; one past the first
/// few too. What's unfolded stays so as you go elsewhere and the list changes.
#[gpui::test]
fn opening_a_sub_session_shows_where_it_is(cx: &mut TestAppContext) {
    let stand_in = sample();
    for n in 0..9 {
        stand_in.add_sub_session(LEAD, &format!("ses_more{n}"), "One more", NOW - (100. + n as f64) * MINUTE, json!({}));
    }
    // One it started itself waits on you: on top, in Needs You.
    let project = "/Users/sam/Projects/api";
    stand_in.add_sub_session(LEAD, "ses_started", "Move the queue", NOW - 70. * MINUTE, json!({ "kind": "project", "project": project, "directory": project, "line": [LEAD], "asked": NOW - MINUTE }));
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "needs-ses_started");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_started"));
    let first = subs(&workspace, cx);
    assert_eq!((first.len(), first[0].as_str(), first[6].as_str()), (7, "ses_started", "all"), "the first six, then Show all");
    click(cx, &format!("all-subs-{LEAD}"));
    assert_eq!(subs(&workspace, cx).len(), 13);

    // Remembered, as a folded project is: another area and back, and a new list.
    click(cx, "rail-bots");
    click(cx, "rail-sessions");
    read(&workspace, cx);
    assert_eq!(subs(&workspace, cx).len(), 13);
    // Folding goes back to the first few.
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.toggle_subs(LEAD, cx);
        workspace.toggle_subs(LEAD, cx);
    });
    cx.run_until_parked();
    assert_eq!(subs(&workspace, cx).len(), 7);
    workspace.update_in(cx, |workspace, _, cx| workspace.toggle_subs(LEAD, cx));
    // From a link or the search: past the first few, all show.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_more8", window, cx));
    cx.run_until_parked();
    assert!(subs(&workspace, cx).contains(&"ses_more8".to_owned()));
}

/// A session another started is only under it where both are in one list, and beside it otherwise:
/// pinned, in another project, or from a box that says no sub-sessions.
#[gpui::test]
fn a_started_session_shows_only_under_its_starter(cx: &mut TestAppContext) {
    let stand_in = sample();
    let (workspace, cx) = open(cx, stand_in.clone());
    let project = workspace.read_with(cx, |workspace, _| workspace.listing().facts(LEAD).unwrap().project.clone().unwrap());
    let started = |project: &str| json!({ "kind": "project", "project": project, "directory": project, "line": [LEAD] });
    stand_in.add_sub_session(LEAD, "ses_started", "Move the queue", NOW - 2. * MINUTE, started(&project));
    stand_in.add_sub_session("ses_recipes", "ses_menu", "Plan the week", NOW - 3. * MINUTE, json!({ "kind": "chat", "line": ["ses_recipes"] }));
    read(&workspace, cx);
    assert!(!shown(cx, "session-project-ses_started") && !shown(cx, "session-chat-ses_menu"));
    point_at(cx, ROW);
    assert!(says(cx, ARROW, "Show 4 sub-sessions"));
    // Finished, with nothing its box calls new (it's its starter's, and didn't answer you): quiet.
    assert!(!["NeedsYou", "AtWork", "New"].iter().any(|mark| shown(cx, &format!("under-{mark}-{LEAD}"))));
    // A new one is said by the row over it.
    stand_in.set_facts("ses_started", |facts| facts["unread"] = json!(NOW - MINUTE));
    read(&workspace, cx);
    assert!(shown(cx, &format!("under-New-{LEAD}")));
    point_at(cx, ROW);
    click(cx, ARROW);
    assert_eq!(subs(&workspace, cx)[0], "ses_started");
    click(cx, "session-sub-ses_started");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_started"));
    workspace.update_in(cx, |workspace, _, cx| workspace.toggle_subs(LEAD, cx));

    // Pinned, it has its own row, which opens it without unfolding its session; still listed there.
    stand_in.set_facts("ses_started", |facts| facts["pinned"] = json!(true));
    read(&workspace, cx);
    click(cx, "session-project-ses_limits");
    click(cx, "session-project-ses_started");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_started"));
    assert!(subs(&workspace, cx).is_empty());
    point_at(cx, ROW);
    assert!(says(cx, ARROW, "Show 4 sub-sessions"));
    stand_in.set_facts("ses_started", |facts| facts["pinned"] = json!(false));
    read(&workspace, cx);
    assert!(!shown(cx, "session-project-ses_started"));

    // From a box before sub-sessions, beside it as before.
    stand_in.set_lacks(&[kuvo_box::sessions::SUB_SESSIONS]);
    read(&workspace, cx);
    assert!(shown(cx, "session-project-ses_started") && shown(cx, "session-chat-ses_menu"));
}

#[gpui::test]
fn a_chats_sub_sessions_fold_the_same(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, sample());
    point_at(cx, "session-chat-ses_recipes");
    let arrow = "session-chat:ses_recipes-fold";
    assert!(says(cx, arrow, "Show 1 sub-session"));
    point_at(cx, "session-chat-ses_recipes");
    click(cx, arrow);
    assert_eq!(subs(&workspace, cx), ["ses_lasagne"]);
    walk_to(&workspace, cx, "session-sub:ses_lasagne");
    press(cx, "left left");
    assert!(subs(&workspace, cx).is_empty());
}

/// A box from before sub-sessions: no arrow and no count, and its subagents show as they did.
#[gpui::test]
fn an_older_boxs_subagents_show_as_before_with_no_arrow(cx: &mut TestAppContext) {
    let stand_in = sample();
    stand_in.set_lacks(&[kuvo_box::sessions::SUB_SESSIONS]);
    stand_in.set_facts(LEAD, |facts| facts["subagents"] = json!(["ses_retry", "ses_load"]));
    let (workspace, cx) = open(cx, stand_in.clone());
    point_at(cx, ROW);
    assert!(!shown(cx, ARROW) && subs(&workspace, cx).is_empty());
    stand_in.set_facts("ses_load", |facts| facts["running"] = json!(true));
    read(&workspace, cx);
    assert_eq!(subs(&workspace, cx), ["ses_load"], "one at work");
    click(cx, ROW);
    assert_eq!(subs(&workspace, cx), ["ses_retry", "ses_load"], "all of them while it's open");
    assert!(!shown(cx, ARROW));
}
