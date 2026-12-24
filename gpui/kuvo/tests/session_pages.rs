//! The sessions list as someone uses it, against the stand-in box: a long project's list shows its
//! first sessions, those at work or waiting on you first, and "Show more" adds the box's next
//! page, 10, then 20, then what's left, with "Show fewer" back (#951); a subagent sits under the
//! session that started it, and opened, says the model and approval it really runs with, or, if it
//! takes no messages, says so with the way to its conversation (#950). Clicks go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::sidebar::Line;
use kuvo::stand_in::{HOME, Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::transport::{Request, Transport};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn website() -> String {
    format!("{HOME}/Projects/website")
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
    cx.simulate_resize(size(px(1280.), px(4000.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// What shows under the Website project: its sessions (a subagent marked `sub:`), then "more" and
/// "fewer" where they show.
fn website_rows(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    let lines = workspace.read_with(cx, |workspace, _| kuvo::sidebar::lines(workspace));
    let at = lines.iter().position(|line| *line == Line::Project(website())).expect("Website");
    lines[at + 1..]
        .iter()
        .take_while(|line| !matches!(line, Line::Project(_) | Line::Chats | Line::ByBots(_) | Line::Archived))
        .map(|line| match line {
            Line::Session { id, section: "sub", .. } => format!("sub:{id}"),
            Line::Session { id, .. } => id.clone(),
            Line::More(_) => "more".into(),
            Line::Fewer(_) => "fewer".into(),
            other => format!("{other:?}"),
        })
        .collect()
}

fn sessions(rows: &[String]) -> usize {
    rows.iter().filter(|row| row.starts_with("ses_")).count()
}

#[gpui::test]
fn a_long_list_shows_those_at_work_first_and_more_in_growing_pages(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // Website: its four, and forty newer.
    for _ in 0..40 {
        stand_in.send(&Request::post("kuvo/sessions", json!({ "project": website() }))).unwrap();
    }
    let (workspace, cx) = open(cx, stand_in.clone());

    // Its first six: the one at work and the one waiting on you first, though forty are newer.
    let first = website_rows(&workspace, cx);
    assert_eq!(&first[..2], ["ses_signup", "ses_cms"]);
    assert_eq!(sessions(&first), 6);
    assert_eq!(first.last().map(String::as_str), Some("more"));
    let label = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, _| workspace.more_of(&website()).map(|more| more.count));
    assert_eq!(label(&workspace, cx), Some(10));
    assert!(bounds(cx, "more-words-Show 10 more of 44").is_some(), "it says how many there are in all");

    // Show more: 10, then 20, then the 8 left; never the whole list at once.
    click(cx, &format!("more-{}", website()));
    let rows = website_rows(&workspace, cx);
    assert_eq!(sessions(&rows), 16);
    assert_eq!(&rows[..6], &first[..6], "the first stay where they were");
    assert_eq!(rows[rows.len() - 2..], ["more", "fewer"]);
    assert_eq!(label(&workspace, cx), Some(20));
    click(cx, &format!("more-{}", website()));
    assert_eq!(sessions(&website_rows(&workspace, cx)), 36);
    assert_eq!(label(&workspace, cx), Some(8));
    assert!(bounds(cx, "more-words-Show all 44").is_some(), "the last page shows them all");
    click(cx, &format!("more-{}", website()));
    let all = website_rows(&workspace, cx);
    assert_eq!(sessions(&all), 44);
    assert_eq!(all.last().map(String::as_str), Some("fewer"), "nothing more to show");
    // Each asked of the box with the cursor it gave.
    let asked = stand_in.seen_at("GET", "kuvo/sessions/page");
    assert_eq!(asked.len(), 3);
    assert!(asked.iter().all(|seen| seen.path.contains("project=") && seen.path.contains("cursor=")));

    // As the list changes, it's read again as far as it was: one at work now comes first.
    stand_in.set_running("ses_lighthouse", true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    let now = website_rows(&workspace, cx);
    assert_eq!(sessions(&now), 44);
    assert!(now[..3].contains(&"ses_lighthouse".to_owned()), "{now:?}");

    // Show fewer: its first six again.
    click(cx, &format!("fewer-{}", website()));
    let fewer = website_rows(&workspace, cx);
    assert_eq!(sessions(&fewer), 6);
    assert_eq!(fewer.last().map(String::as_str), Some("more"));
}

#[gpui::test]
fn a_subagent_sits_under_its_session_and_says_what_it_runs_with(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.subagent_of("ses_sub", "ses_signup");
    stand_in.set_model_state("ses_sub", json!({ "model": { "providerID": "anthropic", "id": "claude-haiku-4-5" }, "name": "Haiku 4.5", "runs": true, "fixed": true }));
    let (workspace, cx) = open(cx, stand_in.clone());

    // It shows once its session is unfolded, never by its session opening.
    click(cx, "session-project-ses_signup");
    assert!(!website_rows(&workspace, cx).contains(&"sub:ses_sub".to_owned()));
    workspace.update_in(cx, |workspace, _, cx| workspace.toggle_subs("ses_signup", cx));
    cx.run_until_parked();
    let rows = website_rows(&workspace, cx);
    let at = rows.iter().position(|row| row == "ses_signup").unwrap();
    assert_eq!(rows[at + 1], "sub:ses_sub", "right under the session that started it");

    // Opened: its real model, named with no choice, and its conversation's approval.
    click(cx, "session-sub-ses_sub");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_sub".to_owned()));
    // (What its composer says, read now rather than as the box streams it.)
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_sub", window, cx));
    cx.run_until_parked();
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    assert_eq!(composer.read_with(cx, |composer, _| composer.chip_label()), Some("Haiku 4.5".to_owned()));
    assert_eq!(composer.read_with(cx, |composer, _| composer.approval().map(|shown| shown.parent.clone())), Some(Some("ses_signup".to_owned())));
    click(cx, "model-chip");
    assert!(bounds(cx, "model-picker").is_none(), "no model to choose");
    assert!(bounds(cx, "composer-card").is_some(), "it takes messages, through its session");

    // One that takes none says so in its box's words, with the way to its session.
    stand_in.set_facts("ses_sub", |facts| facts["messages"] = json!({ "via": "none", "note": "Claude Code's Explore agents can't take messages." }));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "subagent-no-messages").is_some());
    assert!(bounds(cx, "composer-card").is_none(), "no composer that can't send");
    click(cx, "open-parent");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_signup".to_owned()));
}

/// What shows under Chats: its chats, then "more" and "fewer" where they show.
fn chat_rows(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    let lines = workspace.read_with(cx, |workspace, _| kuvo::sidebar::lines(workspace));
    let Some(at) = lines.iter().position(|line| *line == Line::Chats) else { return Vec::new() };
    lines[at + 1..]
        .iter()
        .take_while(|line| !matches!(line, Line::Project(_) | Line::Chats | Line::ByBots(_) | Line::Archived))
        .map(|line| match line {
            Line::Session { id, .. } => id.clone(),
            Line::More(_) => "more".into(),
            Line::Fewer(_) => "fewer".into(),
            other => format!("{other:?}"),
        })
        .collect()
}

/// A long Chats list shows its first few and "Show all", as a project's list does, and its header
/// folds it away and back (#5170).
#[gpui::test]
fn a_long_chats_list_shows_its_first_few_and_folds_under_its_header(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // The stand-in's two chats, and ten more.
    for _ in 0..10 {
        stand_in.send(&Request::post("kuvo/sessions", json!({}))).unwrap();
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    let rows = chat_rows(&workspace, cx);
    assert_eq!(sessions(&rows), kuvo::sidebar::SHOWN, "the first few: {rows:?}");
    assert_eq!(rows.last().map(String::as_str), Some("more"));
    assert!(bounds(cx, "more-chats").is_some());

    assert!(bounds(cx, "more-words-Show all 12").is_some(), "it says how many there are");
    click(cx, "more-chats");
    let rows = chat_rows(&workspace, cx);
    assert_eq!(sessions(&rows), 12, "all of them: {rows:?}");
    assert_eq!(rows.last().map(String::as_str), Some("fewer"), "nothing more to show");
    // Asked of the box, and again as Chats change: the oldest, pinned, comes first there too.
    assert_eq!(stand_in.seen_at("GET", "kuvo/sessions/page").len(), 1);
    let oldest = rows[11].clone();
    stand_in.set_facts(&oldest, |facts| facts["pinned"] = json!(true));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    let rows = chat_rows(&workspace, cx);
    assert_eq!((sessions(&rows), &rows[0]), (12, &oldest), "{rows:?}");
    click(cx, "fewer-chats");
    let rows = chat_rows(&workspace, cx);
    assert_eq!((sessions(&rows), &rows[0]), (kuvo::sidebar::SHOWN, &oldest), "fewer again: {rows:?}");

    click(cx, "header-Chats");
    assert!(chat_rows(&workspace, cx).is_empty(), "folded under its header");
    assert!(bounds(cx, "header-Chats").is_some() && bounds(cx, "session-chat-ses_recipes").is_none());
    click(cx, "header-Chats");
    assert_eq!(sessions(&chat_rows(&workspace, cx)), kuvo::sidebar::SHOWN, "open again");

    // The keyboard does the same: Return on "Show all", then on the header.
    let walk_to = |cx: &mut VisualTestContext, key: &str, by: isize| {
        for _ in 0..200 {
            if workspace.read_with(cx, |workspace, _| workspace.walked() == Some(key)) {
                return;
            }
            workspace.update_in(cx, |workspace, window, cx| workspace.walk(by, window, cx));
            cx.run_until_parked();
        }
        panic!("the keyboard never reached {key}");
    };
    walk_to(cx, "more:chats", 1);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_walked(window, cx));
    cx.run_until_parked();
    assert_eq!(sessions(&chat_rows(&workspace, cx)), 12, "all of them, from the keyboard");
    walk_to(cx, "header:Chats", -1);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_walked(window, cx));
    cx.run_until_parked();
    assert!(chat_rows(&workspace, cx).is_empty(), "folded from the keyboard");
}

/// Just as many chats as show first leave nothing more to show; one more does.
#[gpui::test]
fn chats_offer_more_only_past_the_first_few(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // The stand-in's two chats, and four more.
    for _ in 0..4 {
        stand_in.send(&Request::post("kuvo/sessions", json!({}))).unwrap();
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    let rows = chat_rows(&workspace, cx);
    assert_eq!((rows.len(), sessions(&rows)), (6, 6), "{rows:?}");
    stand_in.send(&Request::post("kuvo/sessions", json!({}))).unwrap();
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    let rows = chat_rows(&workspace, cx);
    assert_eq!((rows.len(), sessions(&rows)), (7, 6), "{rows:?}");
    assert!(bounds(cx, "more-words-Show all 7").is_some());
}

/// A box from before it cut Chats and named every row: the app does both as it did, and "Show all"
/// folds again where it was pressed.
#[gpui::test]
fn an_older_boxs_chats_and_rows_show_as_they_did(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.lists_as_before();
    for _ in 0..10 {
        stand_in.send(&Request::post("kuvo/sessions", json!({}))).unwrap();
    }
    stand_in.set_facts("ses_recipes", |facts| facts["pinned"] = json!(true));
    stand_in.set_facts("ses_signup", |facts| {
        facts.as_object_mut().unwrap().remove("title");
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    let rows = chat_rows(&workspace, cx);
    assert_eq!((sessions(&rows), rows[0].as_str(), rows.last().map(String::as_str)), (6, "ses_recipes", Some("more")), "{rows:?}");
    click(cx, "more-chats");
    let rows = chat_rows(&workspace, cx);
    assert_eq!((sessions(&rows), rows.last().map(String::as_str)), (12, Some("more")), "{rows:?}");
    click(cx, "more-chats");
    assert_eq!(sessions(&chat_rows(&workspace, cx)), 6);
    assert!(stand_in.seen_at("GET", "kuvo/sessions/page").is_empty(), "never asked of a box that can't say");
    assert_eq!(shown_title(&workspace, cx, "ses_signup"), "New Session");
}

fn shown_title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, session: &str) -> String {
    workspace.read_with(cx, |workspace, _| workspace.listing().facts(session).expect("listed").shown_title().to_owned())
}

/// A row is called what its box calls it, untitled or not, and the title to edit stays its own: none.
#[gpui::test]
fn an_untitled_session_is_called_what_its_box_says_and_still_has_no_title(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_signup", |facts| {
        facts.as_object_mut().unwrap().remove("title");
        facts["displayTitle"] = json!("Unnamed there");
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    assert_eq!(shown_title(&workspace, cx, "ses_signup"), "Unnamed there");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_signup").unwrap().title.clone()), None);
    click(cx, "session-project-ses_signup");
    let title = workspace.read_with(cx, |workspace, cx| workspace.title(cx).0);
    assert_eq!(title.as_deref(), Some("Unnamed there"));
}
