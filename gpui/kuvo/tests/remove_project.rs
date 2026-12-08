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
    assert_eq!(asked[0].path, format!("kuvo/projects/remove?directory={}&computer=here", kuvo_box::paths::query_value(&folder)));
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words, (format!("Remove Website on {NAME}?"), format!("Its sessions are archived. The folder {folder} on {NAME} and its files stay on disk."), "Remove".to_owned()), "its computer named as its box names it");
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
    assert_eq!(sent[0].path, format!("kuvo/projects?directory={}&computer=here", kuvo_box::paths::query_value(&folder)));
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

/// Where the box says the folder can't go now, it offers no checkbox at all: it says why once, in
/// what the confirm comes to (#5450). Remove keeps the files.
#[gpui::test]
fn a_folder_that_cant_go_is_said_once_and_stays(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let why = "An agent is still working in the source folder. Stop it first, then remove the project.";
    stand_in.keep_project_folders(why);
    let (workspace, cx) = open(cx, stand_in.clone());
    ask_to_remove(cx, "Website");
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words.1, format!("Its sessions are archived. {why}"));
    assert!(!shown(cx, "remove-project-delete-folder") && !shown(cx, "remove-project-delete-folder-why"), "no checkbox to try");
    click(cx, "remove-project-go");
    let sent = stand_in.seen_at("DELETE", "kuvo/projects");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(serde_json::json!({})));
}

/// A box that can only say the folder can't go as a choice (one from before
/// `projects.remove.remote`): the checkbox is drawn disabled (dimmed, not picked by a click), and
/// its reason is the muted line right under its label, not an error (#5450).
#[gpui::test]
fn a_disabled_choice_looks_it_and_its_reason_sits_under_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&[kuvo_box::session_actions::REMOVE_REMOTE]);
    let why = "Its source folder isn’t available as a directory on this computer.";
    stand_in.keep_project_folders(why);
    let (workspace, cx) = open(cx, stand_in.clone());
    ask_to_remove(cx, "Website");
    let said = workspace.read_with(cx, |workspace, _| workspace.remove_project_why_kept());
    assert_eq!(said.as_deref(), Some(why));
    assert!(shown(cx, "remove-project-delete-folder-disabled"), "drawn disabled");
    let (choice, reason) = (bounds(cx, "remove-project-delete-folder").unwrap(), bounds(cx, "remove-project-delete-folder-why").unwrap());
    let label = bounds(cx, "remove-project-delete-folder-label").unwrap();
    assert!(reason.top() >= choice.bottom() && reason.top() - choice.bottom() <= px(6.), "right under it: {choice:?} {reason:?}");
    assert_eq!(reason.left(), label.left(), "under its label");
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
    stand_in.set_lacks(&[kuvo_box::session_actions::REMOVE_PREVIEW, kuvo_box::session_actions::REMOVE_REMOTE]);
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

/// Another computer's project has Remove Project too (#5451): asked of this computer's box with
/// that computer named, in the words the computer that holds it gives; it removes it there.
#[gpui::test]
fn another_computers_project_is_removed_there_in_its_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "project-Billing"));
    ask_to_remove(cx, "Billing");
    let folder = "/home/sam/billing";
    let asked = stand_in.seen_at("GET", "kuvo/projects/remove");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path, format!("kuvo/projects/remove?directory={}&computer=key_devbox", kuvo_box::paths::query_value(folder)));
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words, ("Remove Billing on devbox?".to_owned(), format!("Its sessions are archived. The folder {folder} on devbox and its files stay on disk."), "Remove".to_owned()));
    assert!(shown(cx, "remove-project-delete-folder"), "devbox offers its folder too");

    click(cx, "remove-project-go");
    let sent = stand_in.seen_at("DELETE", "kuvo/projects");
    assert_eq!(sent.len(), 1, "asked of this computer's box, which takes it to devbox");
    assert_eq!(sent[0].path, format!("kuvo/projects?directory={}&computer=key_devbox", kuvo_box::paths::query_value(folder)));
    assert_eq!(sent[0].body, Some(serde_json::json!({})));
    assert_eq!(devbox.seen_at("DELETE", "kuvo/projects").len(), 1, "removed on devbox");
    assert!(!shown(cx, "remove-project-confirm") && !shown(cx, "project-Billing"));
    assert!(shown(cx, "project-Website"), "this computer's stay");
}

/// The computer that holds it is away: Remove Project is still offered, says the box's refusal in
/// plain words, and removes nothing; Try Again asks once more (#5451).
#[gpui::test]
fn an_away_computers_project_says_why_and_nothing_is_removed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.setup_away("key_devbox", NOW - 20.0 * 60_000.0, false);
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    ask_to_remove(cx, "Billing");
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words.1, "devbox isn't answering; try again when it's back.");
    assert_eq!(words.2, "Try Again");
    assert!(!shown(cx, "remove-project-delete-folder"));
    click(cx, "remove-project-go");
    assert_eq!(stand_in.seen_at("GET", "kuvo/projects/remove").len(), 2, "asked again");
    assert!(stand_in.seen_at("DELETE", "kuvo/projects").is_empty() && devbox.seen_at("DELETE", "kuvo/projects").is_empty(), "nothing removed or queued");
    assert!(shown(cx, "remove-project-confirm") && shown(cx, "project-Billing"));

    // Back: asked again, it's in devbox's words, and goes.
    stand_in.setup_back_at("key_devbox", NOW);
    stand_in.setup_present("key_devbox");
    click(cx, "remove-project-go");
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!((words.0.as_str(), words.2.as_str()), ("Remove Billing on devbox?", "Remove"));
    click(cx, "remove-project-go");
    assert_eq!(devbox.seen_at("DELETE", "kuvo/projects").len(), 1);
}

/// This computer's box from before `projects.remove.remote` can't take a removal to another
/// computer: nothing is asked of it (never its local removal), and the confirm says why.
#[gpui::test]
fn an_older_box_here_never_removes_another_computers_project(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.set_lacks(&[kuvo_box::session_actions::REMOVE_REMOTE]);
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    ask_to_remove(cx, "Billing");
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words.1, "This Mac needs a newer Kuvo Code to remove projects on devbox. It updates by itself: try again once it has.");
    click(cx, "remove-project-go");
    assert!(stand_in.seen_at("GET", "kuvo/projects/remove").is_empty());
    assert!(stand_in.seen_at("DELETE", "kuvo/projects").is_empty() && devbox.seen_at("DELETE", "kuvo/projects").is_empty());
}

/// A long folder gets a line of its own: one line, cut in its middle, the whole path on hover;
/// the sentence around it reads whole (#5450).
#[gpui::test]
fn a_long_folder_has_its_own_line_cut_in_the_middle(cx: &mut TestAppContext) {
    use kuvo_box::transport::{Request, Transport as _};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let folder = "/private/var/folders/x7/k2m9q4h81n_5d0rlw3c6tj8g0000gn/T/run.kuvo.code/agents/mc4-work";
    stand_in.send(&Request::put(format!("kuvo/projects?directory={}", kuvo_box::paths::query_value(folder)), serde_json::json!({}))).unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    ask_to_remove(cx, "mc4-work");
    let (shown_as, whole) = workspace.read_with(cx, |workspace, _| workspace.remove_project_folder_line()).expect("its folder line");
    assert_eq!(whole, folder);
    assert!(shown_as.starts_with("/private/") && shown_as.ends_with("/agents/mc4-work") && shown_as.contains('…'), "{shown_as}");
    let card = bounds(cx, "remove-project-confirm").unwrap();
    let line = bounds(cx, "remove-project-folder").unwrap();
    let (before, after) = (bounds(cx, "remove-project-message").unwrap(), bounds(cx, "remove-project-message-after").unwrap());
    assert!(line.size.height < px(24.), "one line: {line:?}");
    assert!(line.right() <= card.right(), "inside the card: {line:?} {card:?}");
    assert!(before.bottom() <= line.top() && line.bottom() <= after.top(), "on its own line, between the sentence's parts");
    // The whole path, on hover.
    cx.simulate_mouse_move(line.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(600));
    cx.run_until_parked();
    assert!(shown(cx, &format!("tooltip-{folder}")), "its tooltip");
}

/// Another computer's project the list names only by its sessions (no record of its own yet): it's
/// still that computer's to remove, never this one's folder of the same name (#5451).
#[gpui::test]
fn a_project_known_only_by_its_sessions_is_still_its_computers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.setup_projects_unrecorded();
    let (workspace, cx) = open(cx, stand_in.clone());
    ask_to_remove(cx, "billing");
    let asked = stand_in.seen_at("GET", "kuvo/projects/remove");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].path.ends_with("&computer=key_devbox"), "{}", asked[0].path);
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words.0, "Remove Billing on devbox?");
}

/// The other computer goes away between the confirm and Remove: the box's refusal shows, and the
/// button reads the confirm again (Try Again) rather than sending the removal again (#5451).
#[gpui::test]
fn a_refused_removal_reads_the_confirm_again_before_anything_is_sent_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    ask_to_remove(cx, "Billing");
    stand_in.setup_away("key_devbox", NOW - 60_000.0, false);
    click(cx, "remove-project-go");
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!((words.1.as_str(), words.2.as_str()), ("devbox isn't answering; try again when it's back.", "Try Again"));
    assert!(devbox.seen_at("DELETE", "kuvo/projects").is_empty());
    click(cx, "remove-project-go");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/projects").len(), 1, "sent once, not again");
    assert_eq!(stand_in.seen_at("GET", "kuvo/projects/remove").len(), 2, "its confirm read again");
}

/// Another computer's project (#5347): its confirm opens at once, saying it waits for that
/// computer, rather than after a silent pause while its words come over the relay; they fill it
/// in as they come. Nothing can be removed meanwhile.
#[gpui::test]
fn another_computers_confirm_opens_at_once_and_waits_for_its_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.ask_remove_project("key_devbox:/home/sam/billing", window, cx));
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("open at once");
    assert_eq!(words, ("Remove Billing on devbox?".to_owned(), "Waiting for devbox…".to_owned(), "Checking…".to_owned()));
    workspace.update(cx, |workspace, cx| workspace.pick_delete_folder(true, cx));
    cx.run_until_parked();
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert_eq!(words, ("Remove Billing on devbox?".to_owned(), "Its sessions are archived. The folder /home/sam/billing on devbox and its files stay on disk.".to_owned(), "Remove".to_owned()), "in devbox's words");
    assert!(shown(cx, "remove-project-delete-folder"), "its choice, once its words are here");
    assert!(devbox.seen_at("DELETE", "kuvo/projects").is_empty() && stand_in.seen_at("DELETE", "kuvo/projects").is_empty(), "nothing removed while it waited");
}

/// A project on a Windows computer (#5347): its key's folder is whole, drive letter and all, and
/// Remove Project asks that computer about it, never this one.
#[gpui::test]
fn a_windows_computers_project_is_asked_of_it_with_its_whole_folder(cx: &mut TestAppContext) {
    use kuvo_box::transport::{Request, Transport as _};
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let folder = r"C:\Users\sam\api";
    devbox.send(&Request::put(format!("kuvo/projects?directory={}", kuvo_box::paths::query_value(folder)), serde_json::json!({}))).unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    let key = format!("key_devbox:{folder}");
    workspace.update_in(cx, |workspace, window, cx| workspace.ask_remove_project(&key, window, cx));
    cx.run_until_parked();
    let asked = stand_in.seen_at("GET", "kuvo/projects/remove");
    assert_eq!(asked.len(), 1, "its project is listed");
    assert_eq!(asked[0].path, format!("kuvo/projects/remove?directory={}&computer=key_devbox", kuvo_box::paths::query_value(folder)));
    let words = workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm");
    assert!(words.1.contains(&format!("The folder {folder} on devbox")), "{}", words.1);
}
