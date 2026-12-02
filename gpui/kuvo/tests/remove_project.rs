//! Remove Project from a project's ••• in the sidebar, against the stand-in box: a confirm that
//! says plainly what happens (the project leaves Kuvo, its folder and files stay on disk), then the
//! box's `DELETE kuvo/projects` for its folder; the lists change as the box says.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{HOME, NAME, Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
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

/// Opens a project's ••• (it shows under the pointer) and picks Remove Project.
fn ask_to_remove(cx: &mut VisualTestContext, project: &str) {
    let row = bounds(cx, &format!("project-{project}")).unwrap_or_else(|| panic!("{project} isn't listed"));
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, &format!("project-{project}-more"));
    click(cx, "menu-item-Remove Project…");
}

#[gpui::test]
fn removing_a_project_asks_first_in_its_boxs_words_and_the_box_takes_it_off_the_list(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "session-project-ses_signup"));

    // It asks first, in its box's words: what leaves Kuvo, and that the folder stays.
    ask_to_remove(cx, "Website");
    assert!(shown(cx, "remove-project-confirm"));
    let folder = format!("{HOME}/Projects/website");
    let asked = stand_in.seen_at("GET", "kuvo/projects/remove");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path, format!("kuvo/projects/remove?directory={}", kuvo_box::paths::query_value(&folder)));
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words, ("Remove Website?".to_owned(), format!("Its sessions are archived. The folder {folder} on {NAME} and its files stay on disk."), "Remove".to_owned()), "its computer named as its box names it");
    assert!(shown(cx, "remove-project-delete-folder"), "the choice to delete the folder too");
    // Cancel: nothing is asked of the box, and it's still there.
    click(cx, "remove-project-cancel");
    assert!(!shown(cx, "remove-project-confirm") && shown(cx, "project-Website"));
    assert!(stand_in.seen_at("DELETE", "kuvo/projects").is_empty());

    // Remove: the box removes it, by its folder, keeping the files; the list no longer has it.
    ask_to_remove(cx, "Website");
    click(cx, "remove-project-go");
    let sent = stand_in.seen_at("DELETE", "kuvo/projects");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, format!("kuvo/projects?directory={}", kuvo_box::paths::query_value(&folder)));
    assert_eq!(sent[0].body, Some(serde_json::json!({})), "no folder is deleted unless it's picked");
    assert!(stand_in.seen_at("GET", "kuvo/projects").is_empty(), "the box finds the project's folders itself");
    assert!(!shown(cx, "remove-project-confirm"));
    assert!(!shown(cx, "project-Website") && !shown(cx, "session-project-ses_signup"), "gone from the list, its sessions archived");
    assert!(shown(cx, "project-API"), "the others stay");
}

/// Also delete the source folder, picked: the confirm says what that comes to and its button, both
/// the box's, and the box is sent the exact folder it offered.
#[gpui::test]
fn the_folder_goes_too_only_when_its_picked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let folder = format!("{HOME}/Projects/website");
    ask_to_remove(cx, "Website");
    click(cx, "remove-project-delete-folder");
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words.1, format!("Its sessions are archived. The source folder {folder} on {NAME} and its files are moved to the Trash."));
    assert_eq!(words.2, "Remove and Delete Folder");
    // Picked and unpicked again: the files stay.
    click(cx, "remove-project-delete-folder");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm").2, "Remove");
    click(cx, "remove-project-delete-folder");
    click(cx, "remove-project-go");
    let sent = stand_in.seen_at("DELETE", "kuvo/projects");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(serde_json::json!({ "deleteFolder": folder })));
    assert!(!shown(cx, "project-Website"));
}

/// Where the box says the folder can't go now (an agent still working in it), the choice can't be
/// picked and says why, in its words; Remove keeps the files.
#[gpui::test]
fn a_folder_that_cant_go_says_why_and_stays(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let why = "An agent is still working in the source folder. Stop it first, then remove the project.";
    stand_in.keep_project_folders(why);
    let (workspace, cx) = open(cx, stand_in.clone());
    ask_to_remove(cx, "Website");
    let said = workspace.read_with(cx, |workspace, _| workspace.remove_project_why_kept());
    assert_eq!(said.as_deref(), Some(why));
    assert!(shown(cx, "remove-project-delete-folder-why"));
    click(cx, "remove-project-delete-folder");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm").2, "Remove", "not picked");
    click(cx, "remove-project-go");
    let sent = stand_in.seen_at("DELETE", "kuvo/projects");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(serde_json::json!({})));
}

/// A box from before it worded Remove Project (no `projects.remove`): the confirm says what it does
/// as it always did, with no folder to delete, and the box is given the project's folders.
#[gpui::test]
fn an_older_box_is_asked_as_before(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&[kuvo_box::session_actions::REMOVE_PREVIEW]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let folder = format!("{HOME}/Projects/website");
    ask_to_remove(cx, "Website");
    assert!(stand_in.seen_at("GET", "kuvo/projects/remove").is_empty());
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words, ("Remove “Website” from Kuvo?".to_owned(), format!("Its sessions are archived. The folder {folder} on This Mac and its files stay on disk."), "Remove Project".to_owned()));
    assert!(!shown(cx, "remove-project-delete-folder"));
    click(cx, "remove-project-go");
    let sent = stand_in.seen_at("DELETE", "kuvo/projects");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(serde_json::json!({ "folders": [] })));
    assert!(!shown(cx, "project-Website"));
}
