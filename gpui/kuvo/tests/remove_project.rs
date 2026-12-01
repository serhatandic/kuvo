//! Remove Project from a project's ••• in the sidebar, against the stand-in box: a confirm that
//! says plainly what happens (the project leaves Kuvo, its folder and files stay on disk), then the
//! box's `DELETE kuvo/projects` for its folder; the lists change as the box says.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{HOME, Replies, StandIn};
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
fn removing_a_project_asks_first_and_the_box_takes_it_off_the_list(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "session-project-ses_signup"));

    // It asks first, in plain words: what leaves Kuvo, and that the folder stays.
    ask_to_remove(cx, "Website");
    assert!(shown(cx, "remove-project-confirm"));
    let folder = format!("{HOME}/Projects/website");
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words.0, "Remove “Website” from Kuvo?");
    assert_eq!(words.1, format!("Its sessions are archived. The folder {folder} on This Mac and its files stay on disk."));
    assert_eq!(words.2, "Remove Project");
    // Cancel: nothing is asked of the box, and it's still there.
    click(cx, "remove-project-cancel");
    assert!(!shown(cx, "remove-project-confirm") && shown(cx, "project-Website"));
    assert!(stand_in.seen_at("DELETE", "kuvo/projects").is_empty());

    // Remove Project: the box removes it, by its folder, and the list no longer has it.
    ask_to_remove(cx, "Website");
    click(cx, "remove-project-go");
    let sent = stand_in.seen_at("DELETE", "kuvo/projects");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, format!("kuvo/projects?directory={}", kuvo_box::paths::query_value(&folder)));
    assert!(!shown(cx, "remove-project-confirm"));
    assert!(!shown(cx, "project-Website") && !shown(cx, "session-project-ses_signup"), "gone from the list, its sessions archived");
    assert!(shown(cx, "project-API"), "the others stay");
}
