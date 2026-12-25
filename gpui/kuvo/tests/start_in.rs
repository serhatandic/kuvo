//! Start in, opened from the project's name over a new session's message box: every project of
//! every computer in one list. Picking one takes Runs on along, typing finds one by name, the
//! keyboard walks it, and New Project… and No project stay in view however many there are. The
//! boxes are the stand-in and its peer (`devbox`); clicks and typing go through the window.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::models::StartIn;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const HOUR: f64 = 3_600_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1100.), px(820.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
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

fn keys(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

fn typed(cx: &mut VisualTestContext, words: &str) {
    cx.simulate_input(words);
    cx.run_until_parked();
}

fn runs_on(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.landing().read(cx).runs_on().map(str::to_owned))
}

fn place(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> StartIn {
    workspace.read_with(cx, |workspace, _| workspace.landing_place())
}

fn project(key: &str) -> StartIn {
    StartIn::Project(key.to_owned())
}

/// The keyboard is back in the message box.
fn writing(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    cx.update(|window, cx| landing.focus_handle(cx).contains_focused(window, cx))
}

fn make(on: &StandIn, folder: &str, name: &str) {
    BoxClient::new(on.clone()).make_project(folder, Some(name), &[]).unwrap();
}

/// This computer and devbox, each with a Website and one of its own.
fn two_computers() -> (StandIn, StandIn) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    make(&stand_in, "/Users/sam/work/website", "Website");
    make(&stand_in, "/Users/sam/work/garden", "Garden");
    make(&devbox, "/home/sam/website", "Website");
    make(&devbox, "/home/sam/notes", "Notes");
    (stand_in, devbox)
}

/// `count` more on each of the two: "Here 007", "There 007".
fn hundreds(count: usize) -> (StandIn, StandIn) {
    let (stand_in, devbox) = two_computers();
    for at in 0..count {
        make(&stand_in, &format!("/Users/sam/many/here-{at:03}"), &format!("Here {at:03}"));
        make(&devbox, &format!("/home/sam/many/there-{at:03}"), &format!("There {at:03}"));
    }
    (stand_in, devbox)
}

#[gpui::test]
fn one_list_has_every_computers_projects_and_picking_one_takes_runs_on_along(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_computers();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "project-chip");
    assert!(shown(cx, "start-in-on-here") && shown(cx, "start-in-on-key_devbox"), "each computer's under its name");
    assert!(shown(cx, "start-in-/Users/sam/work/garden") && shown(cx, "start-in-key_devbox:/home/sam/notes"));
    click(cx, "start-in-key_devbox:/home/sam/notes");
    assert!(!shown(cx, "start-in"), "it closes");
    assert_eq!(place(&workspace, cx), project("key_devbox:/home/sam/notes"));
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"), "it runs where the project is");
    assert!(writing(&workspace, cx));
    typed(cx, "Tidy the notes");
    keys(cx, "enter");
    let started = devbox.seen_at("POST", "kuvo/sessions");
    assert_eq!(started.len(), 1, "started on devbox");
    assert_eq!(started[0].body.as_ref().unwrap()["project"], json!("/home/sam/notes"), "in its folder there");

    // And back: one of this computer's own.
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    cx.run_until_parked();
    click(cx, "project-chip");
    assert!(shown(cx, "start-in-key_devbox:/home/sam/notes-on"), "what's picked is checked");
    click(cx, "start-in-/Users/sam/work/garden");
    assert_eq!(place(&workspace, cx), project("/Users/sam/work/garden"));
    assert_eq!(runs_on(&workspace, cx), None);
}

#[gpui::test]
fn hundreds_open_at_the_one_picked_with_the_two_choices_under_them_in_view(cx: &mut TestAppContext) {
    let (stand_in, devbox) = hundreds(150);
    let (workspace, cx) = open(cx, stand_in.clone());
    let deep = "key_devbox:/home/sam/many/there-140";
    workspace.update(cx, |workspace, cx| workspace.pick_project(deep, cx));
    cx.run_until_parked();
    let asked = (stand_in.seen().len(), devbox.seen().len());
    click(cx, "project-chip");
    assert_eq!((stand_in.seen().len(), devbox.seen().len()), asked, "opening asks no computer for anything");

    let list = bounds(cx, "start-in-rows").expect("the list");
    let picked = bounds(cx, &format!("start-in-{deep}")).expect("the one picked is drawn");
    assert!(picked.top() >= list.top() && picked.bottom() <= list.bottom(), "and in view");
    let heading = bounds(cx, "start-in-heading").expect("its computer's name stays at the top");
    assert!(heading.top() >= list.top() - px(1.) && heading.bottom() <= picked.top());
    assert!(!shown(cx, "start-in-/Users/sam/work/garden"), "far ones aren't drawn");
    let drawn = |cx: &mut VisualTestContext| (0..150).filter(|at| shown(cx, &format!("start-in-key_devbox:/home/sam/many/there-{at:03}")) || shown(cx, &format!("start-in-/Users/sam/many/here-{at:03}"))).count();
    assert!(drawn(cx) < 20, "only those near are: {}", drawn(cx));

    let under = (bounds(cx, "start-in-new").unwrap(), bounds(cx, "start-in-none").unwrap());
    assert!(under.0.top() >= list.bottom() && under.1.bottom() <= px(820.), "both choices under the list, on screen");
    // Typing narrows it, and what's under the pointer there doesn't move.
    typed(cx, "there 007");
    assert!(shown(cx, "start-in-key_devbox:/home/sam/many/there-007"));
    assert_eq!(drawn(cx), 1);
    assert_eq!((bounds(cx, "start-in-new").unwrap(), bounds(cx, "start-in-none").unwrap()), under);
    keys(cx, "enter");
    assert_eq!(place(&workspace, cx), project("key_devbox:/home/sam/many/there-007"));
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"));
}

#[gpui::test]
fn the_keyboard_walks_the_projects_and_the_two_choices_under_them(cx: &mut TestAppContext) {
    let (stand_in, _devbox) = hundreds(40);
    let (workspace, cx) = open(cx, stand_in);
    workspace.update(cx, |workspace, cx| workspace.pick_place(StartIn::Chat, cx));
    cx.run_until_parked();
    // No project is picked, so the keyboard starts on it: one up is New Project…, then the last.
    click(cx, "project-chip");
    keys(cx, "up up");
    let groups = workspace.read_with(cx, |workspace, cx| workspace.start_groups(cx));
    let last = groups.last().unwrap().projects.last().unwrap().key.clone();
    let list = bounds(cx, "start-in-rows").unwrap();
    let row = bounds(cx, &format!("start-in-{last}")).expect("scrolled into view");
    assert!(row.bottom() <= list.bottom());
    keys(cx, "enter");
    assert_eq!(place(&workspace, cx), project(&last));

    // Past both ends it stays; the first is reached with its computer's name over it.
    click(cx, "project-chip");
    for _ in 0..100 {
        cx.simulate_keystrokes("up");
    }
    cx.run_until_parked();
    let first = bounds(cx, &format!("start-in-{}", groups[0].projects[0].key)).unwrap();
    assert!(bounds(cx, "start-in-on-here").unwrap().bottom() <= first.top());
    keys(cx, "enter");
    assert_eq!(place(&workspace, cx), project(&groups[0].projects[0].key));

    // Escape changes nothing, and you're writing again.
    click(cx, "project-chip");
    typed(cx, "notes");
    keys(cx, "escape");
    assert!(!shown(cx, "start-in") && writing(&workspace, cx));
    assert_eq!(place(&workspace, cx), project(&groups[0].projects[0].key));
}

#[gpui::test]
fn a_name_nobody_has_picks_nothing_and_leaves_the_two_choices(cx: &mut TestAppContext) {
    let (stand_in, _devbox) = two_computers();
    let (workspace, cx) = open(cx, stand_in);
    let before = place(&workspace, cx);
    click(cx, "project-chip");
    typed(cx, "zebra");
    assert!(shown(cx, "start-in-empty") && shown(cx, "start-in-new") && shown(cx, "start-in-none"));
    keys(cx, "enter");
    assert!(shown(cx, "start-in"), "Return has nothing to pick");
    assert_eq!(place(&workspace, cx), before);
    keys(cx, "down down enter");
    assert_eq!(place(&workspace, cx), StartIn::Chat, "the keyboard still reaches No project");
}

#[gpui::test]
fn a_computer_that_isnt_answering_keeps_its_projects_in_view_and_none_can_be_picked(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_computers();
    stand_in.setup_away("key_devbox", NOW - 3.0 * HOUR, false);
    let (workspace, cx) = open(cx, stand_in);
    let before = place(&workspace, cx);
    let groups = workspace.read_with(cx, |workspace, cx| workspace.start_groups(cx));
    assert_eq!(groups[1].away.as_deref(), Some("offline · seen 3h"));
    let asked = devbox.seen().len();
    click(cx, "project-chip");
    click(cx, "start-in-key_devbox:/home/sam/notes");
    assert_eq!((place(&workspace, cx), runs_on(&workspace, cx)), (before.clone(), None), "a click does nothing");
    // The keyboard passes them by, and finding one by name doesn't pick it.
    typed(cx, "notes");
    assert!(shown(cx, "start-in-key_devbox:/home/sam/notes") && shown(cx, "start-in-on-key_devbox"));
    keys(cx, "enter");
    assert_eq!((place(&workspace, cx), runs_on(&workspace, cx)), (before, None));
    assert_eq!(devbox.seen().len(), asked, "it isn't asked");
}

#[gpui::test]
fn projects_of_one_name_are_told_apart(cx: &mut TestAppContext) {
    let (stand_in, _devbox) = two_computers();
    make(&stand_in, "/Users/sam/old/website", "Website");
    let (workspace, cx) = open(cx, stand_in);
    let groups = workspace.read_with(cx, |workspace, cx| workspace.start_groups(cx));
    let said = |at: usize| {
        let mut said: Vec<_> = groups[at].projects.iter().filter(|project| project.name == "Website").map(|project| project.folder.clone()).collect();
        said.sort();
        said
    };
    assert_eq!(said(0), [Some("Projects/website".to_owned()), Some("old/website".to_owned()), Some("work/website".to_owned())], "three on one computer: by their folders");
    assert_eq!(said(1), [None], "on another: by its computer");
    assert!(groups[0].projects.iter().filter(|project| project.name == "Garden").all(|project| project.folder.is_none()));
    click(cx, "project-chip");
    typed(cx, "website");
    click(cx, "start-in-/Users/sam/old/website");
    assert_eq!(place(&workspace, cx), project("/Users/sam/old/website"));
}

#[gpui::test]
fn new_project_is_picked_once_its_made(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_computers();
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "project-chip");
    click(cx, "start-in-new");
    assert!(shown(cx, "create-project") && !shown(cx, "start-in"));
    click(cx, "create-project-add");
    cx.simulate_path_prompt_response(|_| Some(vec![std::path::PathBuf::from("/Users/sam/work/planner")]));
    cx.run_until_parked();
    click(cx, "create-project-create");
    assert_eq!(place(&workspace, cx), project("/Users/sam/work/planner"));
    assert!(writing(&workspace, cx), "and you write");

    // One made on another computer: the session goes there.
    click(cx, "project-chip");
    click(cx, "start-in-new");
    click(cx, "create-project-computer");
    click(cx, "menu-item-devbox");
    click(cx, "create-project-add");
    click(cx, "create-project-browse-Projects");
    click(cx, "create-project-browse-api");
    click(cx, "create-project-browse-add");
    click(cx, "create-project-create");
    assert_eq!(devbox.seen_at("PUT", "kuvo/projects").len(), 3, "made there (after the two it had)");
    assert_eq!(place(&workspace, cx), project("key_devbox:/Users/sam/Projects/api"));
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"));

    // Given up, nothing changes.
    click(cx, "project-chip");
    click(cx, "start-in-new");
    keys(cx, "escape");
    assert!(!shown(cx, "create-project") && writing(&workspace, cx));
    assert_eq!(place(&workspace, cx), project("key_devbox:/Users/sam/Projects/api"));
}

#[gpui::test]
fn a_project_made_while_a_conversation_is_open_leaves_it_open(cx: &mut TestAppContext) {
    let (stand_in, _devbox) = two_computers();
    let (workspace, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_signup", window, cx));
    cx.run_until_parked();
    let before = place(&workspace, cx);
    click(cx, "new-menu");
    click(cx, "menu-item-New Project…");
    click(cx, "create-project-add");
    cx.simulate_path_prompt_response(|_| Some(vec![std::path::PathBuf::from("/Users/sam/work/planner")]));
    cx.run_until_parked();
    click(cx, "create-project-create");
    workspace.read_with(cx, |workspace, _| assert_eq!(workspace.opened(), Some("ses_signup")));
    assert_eq!(place(&workspace, cx), before);
}
