//! The sessions list as it reads: what waits on you pinned on top and marked once, titles in line
//! with their project's name, and no room kept for marks that aren't there. With none, two and six
//! sessions waiting, against the stand-in box.

use gpui::{Bounds, Entity, Hsla, Modifiers, Pixels, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{ActiveTheme, Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const MINUTE: f64 = 60_000.;
/// Waiting besides the stand-in's own two (ses_limits, then ses_cms), the last to ask first.
const FOUR_MORE: [&str; 4] = ["ses_dark", "ses_lighthouse", "ses_push", "ses_webhook"];

fn waiting(count: usize) -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    match count {
        0 => {
            for id in ["ses_limits", "ses_cms"] {
                stand_in.set_facts(id, |facts| {
                    facts.as_object_mut().unwrap().remove("asked");
                });
            }
        }
        2 => {}
        6 => {
            for (ix, id) in FOUR_MORE.iter().enumerate() {
                stand_in.set_facts(id, |facts| facts["asked"] = json!(NOW - (10. + ix as f64) * 24. * 60. * MINUTE));
            }
        }
        _ => unreachable!("none, two or six"),
    }
    stand_in
}

fn open(cx: &mut TestAppContext, stand_in: StandIn, height: f32) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(height)));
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

fn click(cx: &mut VisualTestContext, selector: &str) {
    let place = at(cx, selector).center();
    cx.simulate_click(place, Modifiers::default());
    cx.run_until_parked();
}

/// How many amber dots are painted inside `selector`.
fn amber(cx: &mut VisualTestContext, selector: &str) -> usize {
    let within = at(cx, selector);
    cx.update(|window, cx| {
        let warning = cx.theme().colors.warning;
        let near = |color: Hsla| (color.h - warning.h).abs() < 0.02 && color.s > 0.2;
        let scale = window.scale_factor();
        // (A round is painted in strips, each with the whole round's bounds: once each.)
        let mut found = Vec::new();
        for quad in window.painted_quads().iter()
            .filter(|quad| within.scale(scale).contains(&quad.bounds.center()) && quad.bounds.size.width == quad.bounds.size.height && quad.bounds.size.width <= px(8.).scale(scale))
            .filter(|quad| quad.background.as_solid().is_some_and(near))
        {
            if !found.contains(&quad.bounds) {
                found.push(quad.bounds);
            }
        }
        found.len()
    })
}

#[gpui::test]
fn with_none_waiting_the_list_starts_with_the_projects(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, waiting(0), 1400.);
    assert!(!shown(cx, "sidebar-needs-you") && !shown(cx, "header-Needs You"));
    assert!(shown(cx, "header-Projects"));
    assert_eq!(amber(cx, "sidebar-lists"), 0);
}

#[gpui::test]
fn two_waiting_are_marked_once_each_on_top_and_nowhere_else(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, waiting(2), 1400.);
    assert_eq!(amber(cx, "sidebar-needs-you"), 2, "each once, on top");
    assert!(!shown(cx, "needs-more"), "all of them show");
    // Their own rows, their open projects and the icon of the list you're in don't say it again.
    assert!(shown(cx, "session-project-ses_cms") && shown(cx, "session-project-ses_limits"));
    assert_eq!(amber(cx, "sidebar-lists"), 0);
    assert!(!shown(cx, "project-asking-Website") && !shown(cx, "project-asking-API"));
    assert!(!shown(cx, "rail-sessions-dot-needs-you"));
    // Closed, a project's dot says one in it waits.
    // (Its buttons take the dot's place while the pointer's on it.)
    click(cx, "project-API");
    cx.simulate_mouse_move(point(px(1200.), px(900.)), None, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(amber(cx, "project-asking-API"), 1);
    // From elsewhere, the Sessions icon says it.
    click(cx, "rail-bots");
    assert!(shown(cx, "rail-sessions-dot-needs-you"));
}

/// The same session says the same time on top and in its project: since when it's waited.
#[gpui::test]
fn a_waiting_session_says_when_it_asked_in_both_places(cx: &mut TestAppContext) {
    let stand_in = waiting(2);
    stand_in.set_facts("ses_limits", |facts| {
        facts["asked"] = json!(NOW - 15. * MINUTE);
        facts["updated"] = json!(NOW - 3. * MINUTE);
    });
    let (_, cx) = open(cx, stand_in, 1400.);
    assert!(shown(cx, "needs-when-ses_limits-15m"));
    assert!(shown(cx, "session-said-ses_limits-15m"));
}

#[gpui::test]
fn six_waiting_show_three_and_three_more_which_opens_them_all(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, waiting(6), 1400.);
    let needs = |cx: &mut VisualTestContext| ["ses_limits", "ses_cms"].iter().chain(&FOUR_MORE).filter(|id| bounds(cx, &format!("needs-{id}")).is_some()).count();
    assert_eq!(needs(cx), 3, "three, however many wait");
    assert!(shown(cx, "needs-more-3"), "“3 more”");
    assert!(at(cx, "needs-more").bottom() <= at(cx, "header-Projects").top());
    // One that isn't among the three isn't left looking idle: its own row has the dot.
    assert_eq!(amber(cx, "session-project-ses_push"), 1);
    assert_eq!(amber(cx, "session-project-ses_limits"), 0, "this one is on top");
    // Opened: all six, none marked twice.
    click(cx, "needs-more");
    assert_eq!(needs(cx), 6);
    assert_eq!(amber(cx, "session-project-ses_push"), 0);
    click(cx, "needs-fewer");
    assert_eq!(needs(cx), 3);
    // The keyboard stops on it too, and opens it.
    workspace.update_in(cx, |workspace, window, cx| workspace.focus_search(window, cx));
    cx.simulate_keystrokes("down down down down enter");
    cx.run_until_parked();
    assert_eq!(needs(cx), 6);
}

/// What waits on you stays where it is while the list scrolls under it, and all of many leaves
/// the list its room.
#[gpui::test]
fn needs_you_stays_on_top_while_the_list_scrolls(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, waiting(6), 560.);
    let (needs, projects) = (at(cx, "needs-ses_limits"), at(cx, "header-Projects"));
    let list = at(cx, "sidebar-lists");
    cx.simulate_event(ScrollEvent { position: list.center(), delta: ScrollDelta::Pixels(point(px(0.), px(-60.))), ..Default::default() });
    cx.run_until_parked();
    assert_eq!(at(cx, "needs-ses_limits"), needs, "it doesn't move");
    assert_eq!(at(cx, "header-Projects").top(), projects.top() - px(60.), "the list does");
    click(cx, "needs-more");
    let (pinned, list) = (at(cx, "sidebar-needs-you"), at(cx, "sidebar-lists"));
    assert!(pinned.bottom() <= list.top() && list.size.height > px(120.), "{pinned:?} over {list:?}");
    // Walked with the keyboard, the last row of the list comes into view.
    workspace.update_in(cx, |workspace, window, cx| workspace.focus_search(window, cx));
    cx.simulate_keystrokes("up");
    for _ in 0..60 {
        cx.simulate_keystrokes("down");
    }
    cx.run_until_parked();
    let walked = workspace.read_with(cx, |workspace, _| workspace.walked().map(str::to_owned)).expect("somewhere");
    if walked == "header:Chats" {
        assert!(list.contains(&at(cx, "header-Chats").center()), "in view");
    } else {
        let id = walked.rsplit(':').next().unwrap();
        assert!(list.contains(&at(cx, &format!("session-chat-{id}")).center()), "{walked} is in view");
    }
}

#[gpui::test]
fn a_row_starts_where_its_project_does_and_stays_put_as_its_mark_goes(cx: &mut TestAppContext) {
    let stand_in = waiting(2);
    stand_in.set_facts("ses_dark", |facts| facts["unread"] = json!(NOW - 8. * MINUTE));
    let (workspace, cx) = open(cx, stand_in.clone(), 1400.);
    let project = at(cx, "project-Website");
    let row = at(cx, "session-project-ses_dark");
    assert_eq!(row.left(), project.left(), "no step in, no line: marks are under the folder");
    assert_eq!(row.right(), project.right());
    // Its mark goes: the row stays exactly where it was.
    stand_in.set_facts("ses_dark", |facts| {
        facts.as_object_mut().unwrap().remove("unread");
    });
    read(&workspace, cx);
    assert_eq!(at(cx, "session-project-ses_dark"), row);
}

/// The rail's dots: none on the list you're reading, which says it on its rows; still there once
/// that list is folded away.
#[gpui::test]
fn the_open_areas_icon_has_a_dot_only_while_its_list_is_hidden(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, waiting(2), 900.);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Sessions);
    assert!(!shown(cx, "rail-sessions-dot-needs-you"));
    workspace.update_in(cx, |workspace, window, cx| workspace.toggle_sidebar(window, cx));
    cx.run_until_parked();
    assert!(!shown(cx, "sidebar-lists") && shown(cx, "rail-sessions-dot-needs-you"));
}

/// A new reply is on its own row, so the icon has no dot; in a folded project it has no row, and
/// the icon says it until the project opens again.
#[gpui::test]
fn the_open_areas_icon_keeps_its_dot_for_a_new_reply_in_a_folded_project(cx: &mut TestAppContext) {
    let stand_in = waiting(0);
    stand_in.set_facts("ses_dark", |facts| facts["unread"] = json!(NOW - 8. * MINUTE));
    let (_workspace, cx) = open(cx, stand_in, 1400.);
    assert!(shown(cx, "session-project-ses_dark") && !shown(cx, "rail-sessions-dot-new"));
    click(cx, "project-Website");
    assert!(!shown(cx, "session-project-ses_dark") && shown(cx, "rail-sessions-dot-new"));
    click(cx, "project-Website");
    assert!(shown(cx, "session-project-ses_dark") && !shown(cx, "rail-sessions-dot-new"));
}
