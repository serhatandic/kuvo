//! The side panel as someone uses it, against the stand-in box (nothing real is reached, no git is
//! run): opening it beside a conversation and dragging it wider, Changes as the box groups them, a
//! file's diff, staging and discarding (asked first), committing and the push that didn't go
//! through, the folder's files read a folder at a time with one that can't be read, and branches:
//! switching, a new one, a worktree's Merge into… and a pull request.
//!
//! The views read the box at once here, as the follows would hand them what it says.

use gpui::{AppContext as _, Bounds, Entity, Focusable as _, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, point, px, size};
use kuvo::browser_view::BrowserState;
use kuvo::panel::Kind;
use kuvo::panel::changes::CommitSaid;
use kuvo::panel::files::Shown;
use kuvo::panel::{Load, branches::Said};
use kuvo::stand_in::{Replies, StandIn, git::website};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open<'a>(cx: &'a mut TestAppContext, stand_in: StandIn, session: &str) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(session, window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

/// `open`, in a window tall enough for every changed file's header with the first ones open.
fn open_tall<'a>(cx: &'a mut TestAppContext, stand_in: StandIn, session: &str) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let (workspace, cx) = open(cx, stand_in, session);
    cx.simulate_resize(size(px(1280.), px(2400.)));
    cx.run_until_parked();
    (workspace, cx)
}

#[track_caller]
fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn sent(stand_in: &StandIn, route: &str) -> Vec<serde_json::Value> {
    stand_in.seen_at("POST", route).into_iter().filter_map(|seen| seen.body).collect()
}

#[gpui::test]
fn the_panel_opens_beside_the_conversation_and_keeps_its_width(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    assert!(bounds(cx, "side-panel").is_none(), "closed until it's asked for");

    // ⌥⌘0, as the Mac app's Show Panel: the New tab page, nothing open yet.
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    assert!(bounds(cx, "new-tab").is_some());
    assert!(bounds(cx, "tile-files").is_some(), "the session works in a folder");
    // The tiles are a grid: two equal columns, each tile in its column, a lone last one keeping
    // its column's width, and the section's title over the tiles' left edge.
    let tiles: Vec<_> = ["tile-side-chat", "tile-terminal", "tile-browser", "tile-files"].iter().filter_map(|id| bounds(cx, id)).collect();
    assert!(tiles.len() >= 3, "a last row with a lone tile: {}", tiles.len());
    let grid = bounds(cx, "new-tab-tiles").unwrap();
    for (i, tile) in tiles.iter().enumerate() {
        assert_eq!(tile.size.width, tiles[0].size.width, "tile {i} as wide as the first");
        assert_eq!(tile.left(), tiles[i % 2].left(), "tile {i} in its column");
    }
    assert_eq!(tiles[0].left(), grid.left());
    assert_eq!(tiles[1].right(), grid.right());
    assert_eq!(tiles[1].left() - tiles[0].right(), tiles[2].top() - tiles[0].bottom(), "the same gap across and down");
    // ⌥⌘I: the session's folder's changes, as the box groups them, in a tab of their own.
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    let panel = bounds(cx, "side-panel").expect("the panel");
    let staged = bounds(cx, "change-Staged:src/components/SignupForm.tsx").expect("the sign-up form, staged");
    let unstaged = bounds(cx, "change-Unstaged:src/components/SignupForm.tsx").expect("and its changes since, unstaged");
    let new = bounds(cx, "change-Untracked:src/components/SignupForm.test.tsx").expect("a new file");
    assert!(staged.top() < unstaged.top() && unstaged.top() < new.top());
    let asked = stand_in.seen_at("GET", "kuvo/git/files");
    assert!(asked.last().unwrap().path.contains("directory=%2FUsers%2Fsam%2FProjects%2Fwebsite"), "asked of the session's folder");

    // Dragged wider by its edge.
    let edge = bounds(cx, "panel-edge").unwrap().center();
    cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(point(edge.x - px(100.), edge.y), Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(point(edge.x - px(100.), edge.y), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let wider = bounds(cx, "side-panel").unwrap();
    assert_eq!(wider.size.width, panel.size.width + px(100.));

    // The next conversation has its own width and folder.
    click(cx, "toggle-panel");
    assert!(bounds(cx, "side-panel").is_none());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_limits", window, cx));
    click(cx, "toggle-panel");
    assert_eq!(bounds(cx, "side-panel").unwrap().size.width, panel.size.width);
    let place = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).place().cloned()).unwrap();
    assert_eq!(place.directory, "/Users/sam/Projects/api");
    assert!(bounds(cx, "change-Staged:src/components/SignupForm.tsx").is_none(), "the API has nothing changed");
}

#[gpui::test]
fn a_session_started_with_the_panel_open_shows_its_folder_once_the_box_lists_it(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
    workspace.update(cx, |workspace, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.toggle_panel(cx);
    });
    let place = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).place().map(|place| place.directory.clone()));
    // On the landing view, the project a new one starts in; picking another moves it there.
    assert_eq!(place(&workspace, cx).as_deref(), Some("/Users/sam/Projects/website"));
    workspace.update(cx, |workspace, cx| workspace.pick_place(kuvo_box::models::StartIn::Project("/Users/sam/Projects/api".into()), cx));
    assert_eq!(place(&workspace, cx).as_deref(), Some("/Users/sam/Projects/api"));

    let field = workspace.read_with(cx, |workspace, cx| workspace.landing().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Add a health check route");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.opened().is_some()), "it opens before the box lists it");
    // The box's list comes, with the new session in it: the panel shows its folder.
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(place(&workspace, cx).as_deref(), Some("/Users/sam/Projects/api"));
}

fn panel_folder(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).place().map(|place| place.directory.clone()))
}

#[gpui::test]
fn a_chat_in_the_chats_folder_has_no_folder_in_the_panel(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW), "ses_recipes");
    workspace.update(cx, |workspace, cx| workspace.toggle_panel(cx));
    cx.run_until_parked();
    assert_eq!(panel_folder(&workspace, cx), None);
}

#[gpui::test]
fn a_chat_in_a_folder_of_its_own_shows_that_folder_in_the_panel(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // (A session started in a folder no project holds: a chat there, as its box lists it.)
    stand_in.set_facts("ses_recipes", |facts| facts["directory"] = json!("/Users/sam/scratch/landing"));
    let (workspace, cx) = open(cx, stand_in, "ses_recipes");
    workspace.update(cx, |workspace, cx| workspace.toggle_panel(cx));
    cx.run_until_parked();
    assert_eq!(panel_folder(&workspace, cx).as_deref(), Some("/Users/sam/scratch/landing"));
}

#[gpui::test]
fn each_file_shows_its_diff_under_its_header_as_the_box_sends_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open_tall(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();

    // The first files show open at once, each read in the scope the box listed it with.
    let asked = sent(&stand_in, "kuvo/git/changes");
    assert!(asked.contains(&json!({ "directory": website(), "scope": "staged", "path": "src/components/SignupForm.tsx" })), "in the scope the box listed it with");
    let staged = "diff-Staged:src/components/SignupForm.tsx";
    assert!(bounds(cx, staged).is_some());
    assert!(bounds(cx, "change-Untracked:src/components/SignupForm.test.tsx").is_some());
    assert!(bounds(cx, "diff-Untracked:src/components/SignupForm.test.tsx").is_none(), "the rest a click away");
    // Its long unchanged stretch is folded; a click opens it.
    let fold = format!("{staged}-unchanged-34");
    assert!(bounds(cx, &fold).is_some(), "the unchanged lines between its changes fold");
    click(cx, &fold);
    assert!(bounds(cx, &fold).is_none());
    // Its header folds it, and opens it again.
    click(cx, "change-Staged:src/components/SignupForm.tsx");
    assert!(bounds(cx, staged).is_none());
    click(cx, "change-Staged:src/components/SignupForm.tsx");
    assert!(bounds(cx, staged).is_some());
    // Staged while open, it stays open as the staged file it became, read in its new scope.
    click(cx, "stage-Unstaged:src/lib/validate.ts");
    assert!(bounds(cx, "diff-Staged:src/lib/validate.ts").is_some(), "still open");
    assert_eq!(sent(&stand_in, "kuvo/git/changes").last().unwrap()["scope"], json!("staged"), "read again in its new scope");
}

#[gpui::test]
fn staging_sends_back_what_the_box_listed_and_a_discard_is_asked_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open_tall(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();

    click(cx, "stage-Unstaged:src/lib/validate.ts");
    assert_eq!(sent(&stand_in, "kuvo/git/stage"), [json!({ "root": website(), "path": "src/lib/validate.ts", "status": "modified", "scope": "unstaged" })]);
    assert!(bounds(cx, "change-Staged:src/lib/validate.ts").is_some(), "the list read again shows it staged");
    assert!(bounds(cx, "change-Unstaged:src/lib/validate.ts").is_none());

    click(cx, "unstage-Staged:src/lib/validate.ts");
    assert_eq!(sent(&stand_in, "kuvo/git/unstage").len(), 1);
    assert!(bounds(cx, "change-Unstaged:src/lib/validate.ts").is_some());

    // Discard asks first; Cancel sends nothing.
    click(cx, "discard-Untracked:src/components/SignupForm.test.tsx");
    assert!(bounds(cx, "discard-confirm").is_some());
    click(cx, "discard-cancel");
    assert!(bounds(cx, "discard-confirm").is_none());
    assert!(sent(&stand_in, "kuvo/git/discard").is_empty());

    click(cx, "discard-Unstaged:src/styles/legacy.css");
    click(cx, "discard-confirmed");
    assert_eq!(
        sent(&stand_in, "kuvo/git/discard"),
        [json!({ "root": website(), "path": "src/styles/legacy.css", "status": "deleted", "scope": "unstaged", "stamp": "unstaged:src/styles/legacy.css:1" })],
        "with what it was shown, so the box refuses it once it changed"
    );
}

// The stand-in refuses what the box refuses: a discard that doesn't say what the file was when it
// was listed, so a change here that dropped the stamp would fail these tests.
#[gpui::test]
fn a_discard_with_no_stamp_is_refused_as_the_box_refuses_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, _cx) = open(cx, stand_in.clone(), "ses_signup");
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let listed = client.git_files(&website()).unwrap().files.into_iter().find(|file| file.path == "src/styles/legacy.css").unwrap();
    let mut bare = listed.clone();
    bare.stamp = None;
    let refused = client.discard(&website(), &bare).unwrap_err();
    assert!(refused.to_string().contains("wasn’t discarded"), "{refused}");
    let mut stale = listed.clone();
    stale.stamp = Some("an older one".into());
    assert!(client.discard(&website(), &stale).unwrap_err().to_string().contains("changed since it was listed"));
    assert!(client.git_files(&website()).unwrap().files.iter().any(|file| file.path == "src/styles/legacy.css"), "still there");
    // As it was listed: it goes.
    client.discard(&website(), &listed).unwrap();
    assert!(!client.git_files(&website()).unwrap().files.iter().any(|file| file.path == "src/styles/legacy.css"));
}

#[gpui::test]
fn a_discard_waiting_for_its_confirm_goes_once_its_file_changes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open_tall(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    click(cx, "discard-Unstaged:src/lib/validate.ts");
    assert!(bounds(cx, "discard-confirm").is_some());

    // An agent edits it again meanwhile: the list the follow hands on has it changed.
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let mut files = client.git_files(&website()).unwrap().files;
    let edited = files.iter_mut().find(|file| file.path == "src/lib/validate.ts").unwrap();
    edited.additions = Some(12);
    edited.stamp = Some("unstaged:src/lib/validate.ts:2".into());
    let files: Vec<serde_json::Value> = files
        .iter()
        .map(|file| {
            let mut value = json!({ "path": file.path, "group": format!("{:?}", file.group).to_lowercase(), "status": file.status, "scope": file.scope });
            if let (Some(additions), Some(deletions)) = (file.additions, file.deletions) {
                value["additions"] = json!(additions);
                value["deletions"] = json!(deletions);
            }
            if let Some(discard) = &file.discard {
                value["discard"] = json!(discard);
                value["stamp"] = json!(file.stamp);
            }
            value
        })
        .collect();
    stand_in.set_git_files(&website(), files);
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).changes().unwrap());
    view.update(cx, |view, cx| view.take(client.git_files(&website()), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "discard-confirm").is_none(), "an old confirm never discards what came after");
    assert!(sent(&stand_in, "kuvo/git/discard").is_empty());
}

#[gpui::test]
fn a_files_button_does_what_the_box_says_whatever_group_it_is_in(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    // The box's word alone picks the button: here one that goes against the file's group, and one
    // this app doesn't know (from a newer box).
    stand_in.newer_than_today();
    stand_in.set_git_files(
        &website(),
        vec![
            json!({ "path": "a.ts", "group": "unstaged", "status": "modified", "scope": "unstaged", "stage": "unstage" }),
            json!({ "path": "b.ts", "group": "unstaged", "status": "modified", "scope": "unstaged", "stage": "shelve" }),
            json!({ "path": "c.ts", "group": "staged", "status": "modified", "scope": "staged", "stage": "resolve" }),
        ],
    );
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).changes().unwrap());
    view.update(cx, |view, cx| view.take(client.git_files(&website()), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "unstage-Unstaged:a.ts").is_some());
    assert!(bounds(cx, "stage-Unstaged:a.ts").is_none());
    assert!(bounds(cx, "stage-Unstaged:b.ts").is_none() && bounds(cx, "unstage-Unstaged:b.ts").is_none(), "a word it doesn't know draws no button");
    assert!(bounds(cx, "change-Unstaged:b.ts").is_some(), "and drops no row");
    click(cx, "unstage-Unstaged:a.ts");
    assert_eq!(sent(&stand_in, "kuvo/git/unstage"), [json!({ "root": website(), "path": "a.ts", "status": "modified", "scope": "unstaged" })]);
    // A conflict's is marked resolved by staging it.
    click(cx, "stage-Staged:c.ts");
    assert_eq!(sent(&stand_in, "kuvo/git/stage").len(), 1);
}

#[gpui::test]
fn a_binary_files_diff_says_so_as_the_box_does(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    stand_in.set_git_files(&website(), vec![json!({ "path": "public/favicon.png", "group": "unstaged", "status": "modified", "scope": "unstaged" })]);
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).changes().unwrap());
    view.update(cx, |view, cx| view.take(client.git_files(&website()), cx));
    cx.run_until_parked();
    // (The first file shows open.)
    assert_eq!(view.read_with(cx, |view, _| view.opened("Unstaged:public/favicon.png").and_then(|opened| opened.unshown)), Some("A binary file: no lines to show."));
    assert!(bounds(cx, "diff-Unstaged:public/favicon.png").is_none());

    // And only the box's word: git's words for a binary file in a patch the box doesn't call one
    // (here with no lines either) aren't read as it.
    stand_in.set_git_files(&website(), vec![json!({ "path": "notes.txt", "group": "unstaged", "status": "modified", "scope": "unstaged" })]);
    stand_in.set_git_patch(&website(), "notes.txt", "diff --git a/notes.txt b/notes.txt\nBinary files a/notes.txt and b/notes.txt differ\n");
    view.update(cx, |view, cx| view.take(client.git_files(&website()), cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.opened("Unstaged:notes.txt").and_then(|opened| opened.unshown)), None);
}

#[gpui::test]
fn a_merge_under_way_and_files_staged_elsewhere_are_said(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    stand_in.set_git_state(&website(), 2, Some("merging"));
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    assert!(bounds(cx, "changes-underway").is_some());
    let files = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).changes().unwrap().read(cx).files().ready().cloned()).unwrap();
    assert_eq!(kuvo::panel::changes::commit_takes(&files), "Commits the 3 staged files, 2 of them outside this folder.");
}

#[gpui::test]
fn a_commit_goes_with_its_message_and_a_push_that_didnt_go_offers_push(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).changes().unwrap());
    let field = view.read_with(cx, |view, _| view.message().clone());

    // Nothing written: Commit does nothing.
    click(cx, "commit");
    assert!(sent(&stand_in, "kuvo/git/commit").is_empty());

    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Keep the form when an email is taken");
    click(cx, "commit-push");
    stand_in.fail_next_push();
    click(cx, "commit");
    assert_eq!(sent(&stand_in, "kuvo/git/commit"), [json!({ "directory": website(), "message": "Keep the form when an email is taken", "push": true })]);
    // Committed (what was staged is gone from the list), but not pushed: Push, never the commit again.
    assert!(bounds(cx, "change-Staged:src/components/SignupForm.tsx").is_none());
    assert!(matches!(view.read_with(cx, |view, _| view.said().cloned()), Some(CommitSaid::NotPushed(_))));
    assert_eq!(field.read_with(cx, |field, _| field.text().to_owned()), "", "the message went with the commit");
    click(cx, "push-again");
    assert_eq!(sent(&stand_in, "kuvo/git/push"), [json!({ "directory": website() })]);
    assert_eq!(view.read_with(cx, |view, _| view.said().cloned()), Some(CommitSaid::Pushed));
}

#[gpui::test]
fn files_open_a_folder_at_a_time_and_one_that_cant_be_read_says_why(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-f");
    cx.run_until_parked();
    let root = website();
    assert!(bounds(cx, &format!("tree-{root}/src")).is_some());
    assert!(bounds(cx, &format!("tree-{root}/README.md")).is_some());
    assert!(bounds(cx, &format!("tree-{root}/src/main.tsx")).is_none(), "a folder is read as it opens");

    click(cx, &format!("tree-{root}/src"));
    assert!(stand_in.seen_at("GET", "kuvo/folders").iter().any(|seen| seen.path.contains("%2Fsrc&files=1")));
    assert!(bounds(cx, &format!("tree-{root}/src/main.tsx")).is_some());

    click(cx, &format!("tree-{root}/secrets"));
    assert!(bounds(cx, &format!("unreadable-{root}/secrets")).is_some(), "never shown as empty");
    let rows = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).files().unwrap().read(cx).rows().to_vec());
    assert!(rows.iter().any(|row| matches!(row, kuvo::panel::files::Row::Note { read: kuvo::panel::files::Read::Unreadable(why), .. } if why.reason.as_deref() == Some("Permission denied"))));

    // A file picked opens in a tab of its own, in the Files tab's place, the folder's files beside it.
    click(cx, &format!("tree-{root}/src/components"));
    let form = format!("{root}/src/components/SignupForm.tsx");
    click(cx, &format!("tree-{form}"));
    assert_eq!(showing(&workspace, cx), Some(Kind::File(form.clone())));
    let file = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file()).unwrap();
    assert!(matches!(file.read_with(cx, |file, _| file.read().clone()), Load::Ready(Shown::Text { lines: 58, .. })));
    assert!(bounds(cx, "file-viewer").is_some() && bounds(cx, "file-tree").is_some());
    assert!(bounds(cx, &format!("tree-{root}/src/components/Button.tsx")).is_some(), "the tree as it was left");
    // Another from the tree beside it: a tab of its own too, the first kept.
    click(cx, &format!("tree-{root}/README.md"));
    assert_eq!(showing(&workspace, cx), Some(Kind::File(format!("{root}/README.md"))));
    let tabs = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().len());
    assert_eq!(tabs, 2);
    // The file can come back without its tree. Only showing the tree reads the folders again.
    click(cx, "file-tree-toggle");
    assert!(bounds(cx, "file-tree").is_none() && bounds(cx, "file-viewer").is_some());
    let reads = || stand_in.seen_at("GET", "kuvo/folders").len();
    let before = reads();
    workspace.update(cx, |workspace, cx| workspace.toggle_panel(cx));
    workspace.update(cx, |workspace, cx| workspace.toggle_panel(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "file-tree").is_none() && bounds(cx, "file-viewer").is_some());
    assert_eq!(reads(), before);
    click(cx, "file-tree-toggle");
    assert!(reads() > before);
    assert!(bounds(cx, &format!("tree-{root}/src/main.tsx")).is_some());

    // A picture is read from the owning computer and drawn in the file tab.
    stand_in.put_file(&format!("{root}/public/favicon.png"), preview_png());
    click(cx, &format!("tree-{root}/public"));
    click(cx, &format!("tree-{root}/public/favicon.png"));
    let file = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file()).unwrap();
    assert!(matches!(file.read_with(cx, |file, _| file.read().clone()), Load::Ready(Shown::Unshown(_))));
    assert!(bounds(cx, "files-open-image").is_some());
    assert!(bounds(cx, "file-picture").is_some());
    assert!(stand_in.seen_at("GET", "kuvo/file").iter().any(|seen| seen.path.contains("favicon.png")));
}

#[gpui::test]
fn branches_switch_and_a_new_one_starts_where_this_one_is(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Branches, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "branch-fix/signup-taken-email").is_some());
    assert!(bounds(cx, "branch-merge").is_none(), "Merge into… is a worktree's");

    click(cx, "branch-main");
    assert_eq!(sent(&stand_in, "kuvo/git/switch"), [json!({ "directory": website(), "branch": "main", "create": false })]);

    click(cx, "branch-new");
    cx.simulate_input("feature/password-hints");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in, "kuvo/git/switch").last().unwrap(), &json!({ "directory": website(), "branch": "feature/password-hints", "create": true }));
    assert!(bounds(cx, "branch-feature/password-hints").is_some());
}

#[gpui::test]
fn a_worktrees_branch_merges_where_the_box_says_and_says_why_it_cant(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_dark");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Branches, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).branches().unwrap());

    stand_in.merges_conflict(&["src/styles/theme.css"]);
    click(cx, "branch-merge");
    let said = view.read_with(cx, |view, _| view.said().cloned());
    assert_eq!(said, Some(Said::Failed("main changed some of the same lines: src/styles/theme.css. Nothing was merged.".into())));

    stand_in.merges_conflict(&[]);
    click(cx, "branch-merge");
    assert_eq!(view.read_with(cx, |view, _| view.said().cloned()), Some(Said::Done("Merged into main.".into())));
    assert_eq!(sent(&stand_in, "kuvo/git/merge").len(), 2);
}

#[gpui::test]
fn a_pull_request_starts_from_the_boxs_draft_and_is_made_from_the_session(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Branches, cx));
    cx.run_until_parked();
    click(cx, "branch-pull-request");
    assert!(bounds(cx, "pull-request").is_some());
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).branches().unwrap());
    let title = view.read_with(cx, |view, cx| view.writing().unwrap().title.read(cx).text().to_owned());
    assert_eq!(title, "Keep the sign-up form when an email is taken", "the box's draft");

    click(cx, "pull-request-create");
    assert_eq!(
        sent(&stand_in, "kuvo/git/pull-request"),
        [json!({ "directory": website(), "title": "Keep the sign-up form when an email is taken", "body": "- Keep what was typed when the email is taken\n- Say so beside the email field", "session": "ses_signup" })]
    );
    assert!(matches!(view.read_with(cx, |view, _| view.said().cloned()), Some(Said::PullRequest { url: Some(_), .. })));
}

#[gpui::test]
fn a_pull_request_isnt_offered_where_the_box_says_none_can_be_made(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // The API's session is on main, the branch pull requests go into.
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_limits");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Branches, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "branch-current").is_some());
    assert!(bounds(cx, "branch-pull-request").is_none(), "never offered only to be refused");
    assert!(sent(&stand_in, "kuvo/git/pull-request/draft").is_empty());
}

#[gpui::test]
fn the_list_follows_the_box_as_it_changes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    // What a follow hands on (an agent's edit, staged elsewhere), taken as it would be.
    stand_in.set_git_files(&website(), vec![json!({ "path": "src/main.tsx", "group": "conflicted", "status": "modified", "scope": "uncommitted" })]);
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).changes().unwrap());
    view.update(cx, |view, cx| view.take(client.git_files(&website()), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "change-Conflicted:src/main.tsx").is_some());
    assert!(bounds(cx, "discard-Conflicted:src/main.tsx").is_none(), "a conflict is resolved, not discarded");
    assert!(bounds(cx, "stage-Conflicted:src/main.tsx").is_some(), "Mark as Resolved");
    assert!(bounds(cx, "change-Staged:src/components/SignupForm.tsx").is_none());
}

/// The kind of tab showing in the conversation in view.
fn showing(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Kind> {
    workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().map(|tab| tab.kind.clone()))
}

fn tab_of(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, kind: &Kind) -> u64 {
    workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().iter().find(|tab| &tab.kind == kind).map(|tab| tab.id)).expect("its tab")
}

#[gpui::test]
fn each_conversation_keeps_its_own_tabs_and_the_panel_follows_the_one_in_view(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    assert_eq!(showing(&workspace, cx), Some(Kind::Changes));

    let width = workspace.read_with(cx, |workspace, _| workspace.panel_width());
    workspace.update(cx, |workspace, cx| {
        workspace.start_resize(px(800.), cx);
        workspace.resize_to(px(750.), px(1280.), cx);
        workspace.end_resize(cx);
    });
    // Another conversation starts closed, with its own width and strip, and opens on the tab last open.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_limits", window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "side-panel").is_none());
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.panel_width()), width);
    click(cx, "toggle-panel");
    assert_eq!(showing(&workspace, cx), Some(Kind::Changes));
    click(cx, "toggle-panel");
    assert!(bounds(cx, "change-Staged:src/components/SignupForm.tsx").is_none());

    // Back: its Changes tab is there as it was left.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    assert_eq!(showing(&workspace, cx), Some(Kind::Changes));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.panel_width()), width + px(50.));
    assert!(bounds(cx, "change-Staged:src/components/SignupForm.tsx").is_some());
}

#[gpui::test]
fn tabs_keep_their_names_while_the_strip_has_room(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    for kind in [Kind::Changes, Kind::Files, Kind::Subagents, Kind::SideChat(None)] {
        workspace.update(cx, |workspace, cx| workspace.show_panel(kind, cx));
    }
    cx.run_until_parked();
    let panel = bounds(cx, "side-panel").expect("the panel");
    let tabs: Vec<u64> = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().iter().map(|tab| tab.id).collect());
    assert_eq!(tabs.len(), 4);
    let widths: Vec<Pixels> = tabs.iter().map(|id| bounds(cx, &format!("panel-tab-{id}")).expect("each tab").size.width).collect();
    // Four short names fit a panel this wide: none is squeezed to an icon's width.
    assert!(widths.iter().sum::<Pixels>() < panel.size.width, "they fit: {widths:?} in {:?}", panel.size.width);
    // Each as wide as its name: Subagents' tab wider than Files', none pinned to one width.
    assert!(widths[2] > widths[1] + px(15.), "each as wide as its name: {widths:?}");
    assert!(widths.iter().all(|width| *width > px(72.)), "none squeezed: {widths:?}");

    // More than fit: the strip scrolls, the one showing in view with its name.
    for file in ["src/lib/validate.ts", "src/components/SignupForm.tsx"] {
        workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&format!("{}/{file}", website()), window, cx));
        cx.run_until_parked();
    }
    let showing = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().unwrap().id);
    let tab = bounds(cx, &format!("panel-tab-{showing}")).expect("the file's tab");
    let strip = bounds(cx, "panel-strip").unwrap();
    assert!(tab.left() >= strip.left() && tab.right() <= strip.right(), "the tab showing is in view: {tab:?} in {strip:?}");
}

#[gpui::test]
fn the_plus_at_the_end_of_the_tabs_is_the_only_add_control_and_opens_a_new_tab(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Subagents, cx));
    cx.run_until_parked();
    let before: Vec<u64> = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().iter().map(|tab| tab.id).collect());
    assert_eq!(before.len(), 2);
    let tabs_right = before.iter().map(|id| bounds(cx, &format!("panel-tab-{id}")).expect("a tab").right()).max().unwrap();
    let plus = bounds(cx, "panel-new-tab").expect("the + at the end of the tabs");
    assert!(plus.left() >= tabs_right, "+ sits after the tabs: {plus:?} after {tabs_right:?}");
    assert_eq!(plus.size.height, bounds(cx, &format!("panel-tab-{}", before[0])).unwrap().size.height, "+ is as tall as a tab");

    click(cx, "panel-new-tab");
    let (tabs, active) = workspace.read_with(cx, |workspace, cx| {
        let panel = workspace.panel().read(cx);
        (panel.strip().unwrap().tabs().iter().map(|tab| tab.id).collect::<Vec<_>>(), panel.active().unwrap().clone())
    });
    assert_eq!(tabs.len(), 3, "the + added a tab: {tabs:?}");
    assert_eq!(&tabs[..2], &before[..]);
    let new_id = tabs[2];
    assert_eq!(active.id, new_id, "the new tab is selected");
    assert_eq!(active.kind, Kind::New);
    assert!(bounds(cx, "new-tab").is_some());
    assert!(bounds(cx, "new-tab-search").is_some(), "the New tab page's search/address field");
    assert!(bounds(cx, &format!("panel-tab-{new_id}")).is_none(), "no “+ New tab” pseudo-tab of its own");
    assert!(bounds(cx, "panel-new-tab").is_some(), "one + at the end");

    // Clicking + again shows the same New tab page; there is only ever one.
    click(cx, "panel-new-tab");
    let again: Vec<u64> = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().iter().map(|tab| tab.id).collect());
    assert_eq!(again, tabs, "one New tab page at a time");
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).active().unwrap().id), new_id);
}

#[gpui::test]
fn plus_opens_the_new_tab_page_a_tile_takes_its_place_and_closing_the_last_tab_leaves_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    assert!(bounds(cx, "panel-new-tab").is_none(), "nothing but the New tab page: no + beside it");

    click(cx, "tile-files");
    assert_eq!(showing(&workspace, cx), Some(Kind::Files));
    assert!(bounds(cx, &format!("tree-{}/src", website())).is_some());
    let strip = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().len());
    assert_eq!(strip, 1, "the tile took the New tab page's place");

    click(cx, "panel-new-tab");
    assert_eq!(showing(&workspace, cx), Some(Kind::New));
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    assert_eq!(showing(&workspace, cx), Some(Kind::Changes), "it took the New tab page's place too");

    let files = tab_of(&workspace, cx, &Kind::Files);
    let changes = tab_of(&workspace, cx, &Kind::Changes);
    click(cx, &format!("panel-tab-close-{changes}"));
    assert_eq!(showing(&workspace, cx), Some(Kind::Files));
    click(cx, &format!("panel-tab-close-{files}"));
    assert_eq!(showing(&workspace, cx), Some(Kind::New), "never an empty panel");

    click(cx, "panel-close");
    assert!(bounds(cx, "side-panel").is_none());
    assert!(!workspace.read_with(cx, |workspace, _| workspace.is_panel_open()));
}

#[gpui::test]
fn in_a_narrow_window_the_panel_slides_over_the_conversation_and_a_click_beside_it_closes_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_resize(size(px(740.), px(760.)));
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    let sheet = bounds(cx, "panel-sheet").expect("over the conversation");
    let content = bounds(cx, "workspace-content").unwrap();
    assert!(bounds(cx, "panel-edge").is_none(), "not beside it");
    assert!(content.right() > sheet.left(), "the conversation keeps its width under it");
    assert!(bounds(cx, "change-Staged:src/components/SignupForm.tsx").is_some());

    let beside = point(sheet.left() - px(40.), content.center().y);
    cx.simulate_click(beside, Modifiers::default());
    cx.run_until_parked();
    assert!(!workspace.read_with(cx, |workspace, _| workspace.is_panel_open()));

    // A wide window again: beside it.
    cx.simulate_resize(size(px(1280.), px(820.)));
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    assert!(bounds(cx, "panel-edge").is_some());
    assert!(bounds(cx, "panel-sheet").is_none());
}

#[gpui::test]
fn the_filter_and_the_new_tab_search_open_what_the_box_finds(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    let root = website();
    // Files: what the box finds for the filter, best first, in the tree's place.
    cx.simulate_keystrokes("secondary-alt-f");
    cx.run_until_parked();
    let filter = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).files().unwrap().read(cx).filter().clone());
    cx.update(|window, cx| window.focus(&filter.focus_handle(cx), cx));
    cx.simulate_input("signup");
    cx.run_until_parked();
    let asked = stand_in.seen_at("GET", "kuvo/files/find");
    assert!(asked.last().unwrap().path.contains("q=signup"), "the box is asked");
    let found = bounds(cx, &format!("found-{root}/src/components/SignupForm.tsx")).expect("the form");
    let test = bounds(cx, &format!("found-{root}/src/components/SignupForm.test.tsx")).expect("its test");
    assert!(found.top() < test.top(), "in the box's order");
    assert!(bounds(cx, &format!("tree-{root}/src")).is_none());
    let first = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).files().unwrap().read(cx).found().unwrap().files[0].path.clone());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(showing(&workspace, cx), Some(Kind::File(first)), "Enter opens the first the box found");

    // The New tab page: the same, and a file found opens in its place.
    let tabs = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().map(|strip| strip.tabs().to_vec()));
    assert!(bounds(cx, "panel-new-tab").is_some(), "+ beside {tabs:?}");
    click(cx, "panel-new-tab");
    cx.simulate_input("validate");
    cx.run_until_parked();
    click(cx, &format!("new-tab-found-{root}/src/lib/validate.ts"));
    assert_eq!(showing(&workspace, cx), Some(Kind::File(format!("{root}/src/lib/validate.ts"))));
    assert!(bounds(cx, "new-tab").is_none());
    // Closed and opened again: its tabs as they were, + beside them.
    click(cx, "panel-close");
    click(cx, "toggle-panel");
    let tabs = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().map(|strip| strip.tabs().to_vec()));
    assert!(bounds(cx, "panel-new-tab").is_some(), "+ beside {tabs:?} once it's open again");
    click(cx, "panel-new-tab");
    cx.simulate_input("nothing-like-this");
    cx.run_until_parked();
    assert!(bounds(cx, "tile-files").is_none(), "what it found (none) in the tiles' place");
}

#[gpui::test]
fn a_file_the_conversation_names_opens_in_its_tab(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open_tall(cx, stand_in.clone(), "ses_signup");
    // (Its step's group opened, as you would.)
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.update(cx, |view, cx| view.open_step("msg_s2", 1, cx));
    cx.run_until_parked();
    click(cx, "tool-file-msg_s2:1");
    assert!(workspace.read_with(cx, |workspace, _| workspace.is_panel_open()));
    assert_eq!(showing(&workspace, cx), Some(Kind::File(format!("{}/src/components/SignupForm.tsx", website()))));
    assert!(bounds(cx, "file-viewer").is_some());
}

/// The number is of all that are done, and scrolling to the end brings the older ones.
#[gpui::test]
fn the_subagents_tab_counts_all_done_and_brings_the_older_ones_as_its_scrolled(cx: &mut TestAppContext) {
    for (count, pages) in [(101, 1), (2_345, 23)] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let subagent = |at: usize| json!({ "session": format!("ses_d{at:04}"), "title": "Read the tests", "started": NOW - 9_000_000., "ended": NOW - 60_000. * (at + 1) as f64, "state": "finished" });
        stand_in.set_subagents_done("ses_signup", (0..count).map(subagent).collect());
        let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
        workspace.update(cx, |workspace, cx| workspace.arrive(kuvo::panel::Arrival::Subagents(None), cx));
        cx.run_until_parked();
        assert!(bounds(cx, &format!("subagents-Done-{count}")).is_some(), "{count}");
        let reads = || stand_in.seen_at("GET", "kuvo/work/subagents/ses_signup/done").len();
        assert_eq!(reads(), 0);
        let at = bounds(cx, "subagents-list").unwrap().center();
        let last = format!("subagent-ses_d{:04}", count - 1);
        for _ in 0..200 {
            cx.simulate_event(gpui::ScrollEvent { position: at, delta: gpui::ScrollDelta::Lines(gpui::point(0., -100.)), ..Default::default() });
            cx.run_until_parked();
            if bounds(cx, &last).is_some() {
                break;
            }
        }
        assert!(bounds(cx, &last).is_some(), "{count}: the oldest is reached");
        assert_eq!(reads(), pages, "{count}: each page once");
        assert!(bounds(cx, "subagents-show-older").is_none(), "{count}: that's all of them");
        assert!(bounds(cx, "subagent-ses_d0000").is_none(), "{count}: rows far off screen aren't drawn");
    }
}

#[gpui::test]
fn the_subagents_tab_lists_those_at_work_and_done_and_opens_one_to_its_conversation(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background("ses_signup", json!({ "commands": [], "subagents": [{ "session": "ses_sub", "since": NOW - 30_000.0, "title": "Check the other forms" }] }), &[]);
    stand_in.set_subagents_done("ses_signup", vec![json!({ "session": "ses_dark", "title": "Read the error codes", "started": NOW - 260_000_000.0, "ended": NOW - 259_000_000.0, "state": "finished", "model": "Claude Sonnet 4.6" })]);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.arrive(kuvo::panel::Arrival::Subagents(None), cx));
    cx.run_until_parked();
    assert_eq!(showing(&workspace, cx), Some(Kind::Subagents));
    let working = bounds(cx, "subagent-ses_sub").expect("at work");
    let done = bounds(cx, "subagent-ses_dark").expect("done");
    assert!(working.top() < done.top());
    assert_eq!(stand_in.seen_at("GET", "kuvo/work/subagents/ses_signup").len(), 1, "as the box lists them");

    click(cx, "subagent-ses_dark");
    assert!(bounds(cx, "subagent-transcript").is_some() && bounds(cx, "subagents-list").is_none());
    let rows = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).subagents().unwrap().read(cx).opened().map(str::to_owned));
    assert_eq!(rows.as_deref(), Some("ses_dark"));
    click(cx, "subagent-back");
    // One with a conversation: its rows drawn in the tab.
    stand_in.set_subagents_done("ses_signup", vec![json!({ "session": "ses_limits", "title": "Audit email rate limits", "started": NOW - 9_000.0, "ended": NOW - 8_000.0, "state": "finished" })]);
    workspace.update(cx, |workspace, cx| workspace.arrive(kuvo::panel::Arrival::Subagents(Some("ses_limits".into())), cx));
    cx.run_until_parked();
    let transcript = bounds(cx, "subagent-transcript").unwrap();
    let row = bounds(cx, "entry-msg_l1").expect("its first message drawn");
    assert!(row.size.height > px(0.) && row.left() >= transcript.left(), "in the tab");
    workspace.update(cx, |workspace, cx| workspace.arrive(kuvo::panel::Arrival::Subagents(None), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "subagents-list").is_some());
    // Open, to talk to it: its conversation in the window.
    click(cx, "subagent-ses_dark");
    click(cx, "subagent-open");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_dark"));
}

/// A side chat is a session of its own beside the conversation (not a fork of it, nor read-only):
/// a new one's composer starts it on the box beside the conversation, on the conversation's model
/// as its box offers it, with the first message going to it, never to the conversation; the tab is
/// that session's from then on, and it opens again from the conversation's Activity.
#[gpui::test]
fn a_side_chat_starts_a_session_of_its_own_beside_the_conversation(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    let before = stand_in.messages_of("ses_signup").len();
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    click(cx, "tile-side-chat");
    assert_eq!(showing(&workspace, cx), Some(Kind::SideChat(None)));
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).side_chat()).unwrap();
    let composer = view.read_with(cx, |view, cx| view.composer(cx));
    // The conversation's own composer: its model chip on the conversation's model, as its box says.
    let main_model = stand_in.model_of("ses_signup");
    assert_eq!(composer.read_with(cx, |composer, _| composer.model()).map(|model| serde_json::to_value(model).unwrap()), Some(main_model.clone()));
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Why check 23505?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    // Started on the box beside the conversation, on its model: a session of its own.
    let starts = stand_in.starts();
    let start = starts.last().expect("a session started");
    assert_eq!(start["side"], json!("ses_signup"));
    let side = start["session"].as_str().unwrap().to_owned();
    assert_eq!(sent(&stand_in, "kuvo/sessions").last().unwrap()["model"], main_model);
    assert_eq!(stand_in.side_chats_of("ses_signup"), [side.clone()]);
    assert_eq!(showing(&workspace, cx), Some(Kind::SideChat(Some(side.clone()))), "the tab is its session's now");
    assert_eq!(view.read_with(cx, |view, cx| view.session(cx)), Some(side.clone()));
    // Its first message went to it, and nothing to the conversation, whose transcript is as it was.
    assert_eq!(sent(&stand_in, &format!("kuvo/sessions/{side}/send")).len(), 1);
    assert!(sent(&stand_in, "kuvo/sessions/ses_signup/send").is_empty());
    assert_eq!(stand_in.messages_of("ses_signup").len(), before);
    // The composer under it is its session's, and keeps the keyboard for the next message.
    let composer = view.read_with(cx, |view, cx| view.composer(cx));
    assert_eq!(composer.read_with(cx, |composer, _| composer.target().clone()), kuvo::composer::Target::Session { id: side.clone(), place: kuvo_box::messages::Where::Engine });
    cx.simulate_input("And the bucket?");
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "And the bucket?");

    // Closed, it's put away on its box (its tab doesn't come back by itself), and it's in the
    // conversation's Activity, which opens it again and brings it back.
    let put_away = |stand_in: &StandIn| BoxClient::new(stand_in.clone()).side_chats("ses_signup").unwrap().sides.iter().find(|each| each.session == side).map(|each| each.archived);
    assert_eq!(put_away(&stand_in), Some(false));
    stand_in.set_activity_card(&[("side-chats", true)]);
    let tab = tab_of(&workspace, cx, &Kind::SideChat(Some(side.clone())));
    click(cx, &format!("panel-tab-close-{tab}"));
    assert_eq!(put_away(&stand_in), Some(true));
    click(cx, "conversation-activity-button");
    click(cx, "activity-side-chats");
    click(cx, &format!("activity-side-chat-{side}"));
    assert_eq!(showing(&workspace, cx), Some(Kind::SideChat(Some(side.clone()))));
    assert_eq!(put_away(&stand_in), Some(false));
}

#[gpui::test]
fn a_side_chat_starting_during_a_switch_keeps_its_original_tab(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    click(cx, "tile-side-chat");
    let tab = tab_of(&workspace, cx, &Kind::SideChat(None));
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).side_chat()).unwrap();
    let composer = view.read_with(cx, |view, cx| view.composer(cx));
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Check the signup flow");

    // Switch before GPUI dispatches the start event from the first send.
    workspace.update_in(cx, |workspace, window, cx| {
        composer.update(cx, |composer, cx| composer.send(cx));
        workspace.open_read_at_once("ses_limits", window, cx);
    });
    cx.run_until_parked();
    let sides = stand_in.side_chats_of("ses_signup");
    assert_eq!(sides.len(), 1);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    let started = Kind::SideChat(Some(sides[0].clone()));
    assert_eq!(showing(&workspace, cx), Some(started.clone()));
    assert_eq!(tab_of(&workspace, cx, &started), tab);
}

/// Its tabs come back: going to another conversation and back keeps them, and a conversation
/// opened afresh (the app started again) shows its side chats' tabs as its box lists them.
#[gpui::test]
fn a_conversations_side_chats_come_back_as_tabs_when_it_opens(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_side_chat_example("ses_signup", "ses_side_kept", NOW - 300_000., false, None);
    // One whose tab was closed: put away, it doesn't come back by itself.
    stand_in.add_side_chat("ses_signup", "ses_side_closed", "Closed before", false, Vec::new(), NOW - 600_000.);
    BoxClient::new(stand_in.clone()).archive_session("ses_side_closed", true).unwrap();
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    let kept = Kind::SideChat(Some("ses_side_kept".into()));
    assert_eq!(showing(&workspace, cx), Some(Kind::Changes), "the tab showing stays the one it starts on");
    let tab = tab_of(&workspace, cx, &kept);
    let closed = Kind::SideChat(Some("ses_side_closed".into()));
    assert!(workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().iter().all(|tab| tab.kind != closed)), "a side chat put away stays away");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_limits", window, cx));
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    assert_eq!(tab_of(&workspace, cx, &kept), tab, "the same tab, as it was left");
    click(cx, &format!("panel-tab-{tab}"));
    assert_eq!(showing(&workspace, cx), Some(kept.clone()));
    // Its own transcript: its agent's answer, a row of its own after its three steps.
    assert!(bounds(cx, "entry-msg_side_a#3").is_some(), "its answer");

    // Opened by itself (a notice of what it asks, say), it opens beside its conversation, in its tab.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_limits", window, cx));
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_side_kept", window, cx));
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_signup"));
    assert_eq!(showing(&workspace, cx), Some(kept));
}

/// It draws as a conversation does (#5639): its messages and tool rows scroll, the composer sits
/// under them, and the end of a long answer stays above the composer, nothing over it.
#[gpui::test]
fn a_side_chat_draws_its_transcript_and_tool_rows_above_its_composer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_side_chat_example("ses_signup", "ses_side_long", NOW - 300_000., false, None);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::SideChat(Some("ses_side_long".into())), cx));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let side = bounds(cx, "side-chat").expect("the side chat");
    let card = bounds(cx, "composer-card").expect("a composer");
    assert!(side.contains(&card.center()), "the side chat's own composer: {card:?} in {side:?}");
    let answer = bounds(cx, "entry-msg_side_a#3").expect("its answer");
    assert!(side.contains(&answer.origin), "its answer in the side chat");
    assert!(answer.bottom() <= card.top() + px(1.), "the answer ends above the composer: {answer:?}, {card:?}");
}

/// Pictures go with its messages as with any conversation's, and another model than the
/// conversation's can be picked for it; the conversation keeps its own.
#[gpui::test]
fn a_side_chat_starts_on_the_model_picked_with_a_picture(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::SideChat(None), cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).side_chat()).unwrap();
    let composer = view.read_with(cx, |view, cx| view.composer(cx));
    let folder = tempfile::tempdir().unwrap();
    let picture = folder.path().join("error.png");
    // A 1×1 PNG.
    std::fs::write(&picture, [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0, 0x05, 0, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82]).unwrap();
    composer.update(cx, |composer, cx| {
        composer.pick(kuvo_box::typed::ModelRef { provider_id: "anthropic".into(), id: "claude-sonnet-5-5".into(), variant: Some("low".into()) }, cx);
        composer.attach([picture.clone()], cx);
        composer.field().update(cx, |field, cx| field.set_text("What's wrong here?", cx));
    });
    cx.run_until_parked();
    composer.update(cx, |composer, cx| composer.send(cx));
    cx.run_until_parked();
    let start = stand_in.starts().last().cloned().expect("started");
    let side = start["session"].as_str().unwrap().to_owned();
    let asked = sent(&stand_in, "kuvo/sessions");
    assert_eq!(asked.last().unwrap()["side"], json!("ses_signup"));
    assert_eq!(asked.last().unwrap()["model"]["id"], json!("claude-sonnet-5-5"));
    assert_eq!(asked.last().unwrap()["model"]["variant"], json!("low"));
    let message = sent(&stand_in, &format!("kuvo/sessions/{side}/send"));
    assert_eq!(message.len(), 1);
    let files = message[0]["files"].as_array().cloned().unwrap_or_default();
    assert_eq!(files.len(), 1, "{message:?}");
    // (Its path on this computer, or its bytes for another's.)
    assert!(files[0]["uri"].as_str().is_some_and(|uri| uri.ends_with("/error.png") || uri.starts_with("data:image/png")), "the picture goes with it: {files:?}");
    assert!(stand_in.seen_at("POST", "api/session/ses_signup/model").is_empty(), "the conversation stays on its own model");
}

/// Beside a conversation on another of your computers, it starts there, as that conversation runs.
#[gpui::test]
fn a_side_chat_beside_a_conversation_on_another_computer_starts_there(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let machine = stand_in.peer_box("key_devbox").expect("the machine");
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_releases");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::SideChat(None), cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).side_chat()).unwrap();
    let composer = view.read_with(cx, |view, cx| view.composer(cx));
    composer.update(cx, |composer, cx| composer.field().update(cx, |field, cx| field.set_text("What's the release waiting on?", cx)));
    composer.update(cx, |composer, cx| composer.send(cx));
    cx.run_until_parked();
    assert_eq!(machine.side_chats_of("ses_releases").len(), 1, "started on the conversation's computer");
    assert!(stand_in.side_chats_of("ses_releases").is_empty());
}

/// Each side chat's tab goes by its session's title, as its box words it (#5643): "Side chat" only
/// until it has one. A long title shortens as the strip's other tabs do.
#[gpui::test]
fn side_chat_tabs_are_named_after_their_sessions(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_side_chat("ses_signup", "ses_side_why", "Why 409?", false, Vec::new(), NOW - 600_000.);
    let long = "Which of the sign-up form's errors keep what was typed, and which clear the field?";
    stand_in.add_side_chat("ses_signup", "ses_side_long", long, false, Vec::new(), NOW - 300_000.);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    let name = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext, kind: Kind| {
        let id = tab_of(workspace, cx, &kind);
        (id, workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).tab_title(id, cx)).map(|title| title.to_string()))
    };
    let (why, said) = name(&workspace, cx, Kind::SideChat(Some("ses_side_why".into())));
    assert_eq!(said.as_deref(), Some("Why 409?"));
    let (long_tab, said) = name(&workspace, cx, Kind::SideChat(Some("ses_side_long".into())));
    assert_eq!(said.as_deref(), Some(long));
    // A new one: "Side chat", until its session has a title.
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::SideChat(None), cx));
    cx.run_until_parked();
    let (_, said) = name(&workspace, cx, Kind::SideChat(None));
    assert_eq!(said.as_deref(), Some("Side chat"));
    // The long one shortened, as wide as any tab gets; the short one as wide as its name.
    let (short, long) = (bounds(cx, &format!("panel-tab-{why}")).expect("its tab"), bounds(cx, &format!("panel-tab-{long_tab}")).expect("its tab"));
    assert!(long.size.width <= px(201.), "the long name is cut short: {:?}", long.size.width);
    assert!(short.size.width < long.size.width, "the short one is as wide as its name: {short:?} {long:?}");
}

/// Beside a conversation on another of your computers, a side chat's messages go through this
/// computer's delivery to it, as a session's there do, and its model's Sign In, Install and Add
/// Key open your Accounts (#5644).
#[gpui::test]
fn a_side_chat_on_another_computer_sends_through_this_computers_delivery(cx: &mut TestAppContext) {
    // (Accounts reads its page on a thread of its own: what that hands on is let in from the start.)
    cx.executor().allow_parking();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let machine = stand_in.peer_box("key_devbox").expect("the machine");
    machine.add_side_chat("ses_releases", "ses_releases_side", "What's the release waiting on?", false, Vec::new(), NOW - 300_000.);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_releases");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::SideChat(Some("ses_releases_side".into())), cx));
    cx.run_until_parked();
    // (The tab on screen's: opened again, the stand-in's other computer is a new connection, and the
    // tab is made again for it.)
    let on_screen = |cx: &mut VisualTestContext| {
        let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).side_chat()).unwrap();
        view.read_with(cx, |view, cx| view.composer(cx))
    };
    let composer = on_screen(cx);
    assert_eq!(composer.read_with(cx, |composer, _| composer.session_on().map(str::to_owned)).as_deref(), Some("key_devbox"));

    // Its model's Sign In, Install and Add Key: your accounts.
    for (action, missing, label) in [("signIn", "signIn", "Sign In"), ("install", "install", "Install"), ("addKey", "key", "Add Key")] {
        workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_releases", window, cx));
        cx.run_until_parked();
        assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), kuvo::area::Area::Sessions, "{label}: from the conversation");
        let composer = on_screen(cx);
        let state = json!({
            "model": { "providerID": "claude-code", "id": "opus", "variant": "high" }, "runs": false, "missing": missing,
            "account": { "id": "claude-code", "name": "Claude Code" }, "refusal": format!("opus can't run there: {label}, or choose another model."),
            "action": { "do": action, "label": label, "help": format!("{label} for Claude Code") },
        });
        machine.set_model_state("ses_releases_side", state);
        composer.update(cx, |composer, cx| composer.read_at_once(cx));
        cx.run_until_parked();
        let offered = composer.read_with(cx, |composer, _| composer.unavailable()).and_then(|unavailable| unavailable.action);
        assert_eq!(offered.map(|action| action.label).as_deref(), Some(label), "its chip offers it");
        composer.update(cx, |composer, cx| composer.take_model_action(cx));
        cx.run_until_parked();
        let (area, place) = workspace.read_with(cx, |workspace, cx| {
            let area = workspace.area();
            (area, workspace.area_view(area).and_then(|view| view.read(cx).settings().map(|settings| settings.read(cx).place())))
        });
        assert!(area == kuvo::area::Area::Settings, "{label} opened {area:?}");
        assert_eq!(place.as_deref(), Some(kuvo::settings::ACCOUNTS), "{label}");
    }

    // A message: handed to this computer's box, for devbox.
    let composer = on_screen(cx);
    composer.update(cx, |composer, cx| composer.field().update(cx, |field, cx| field.set_text("And the changelog?", cx)));
    composer.update(cx, |composer, cx| composer.send(cx));
    cx.run_until_parked();
    let local = stand_in.seen_at("POST", "kuvo/sessions/ses_releases_side/delivery");
    assert_eq!(local.len(), 1, "handed to this computer's delivery");
    assert!(local[0].path.ends_with("?computer=key_devbox"), "for devbox: {}", local[0].path);
    assert!(machine.seen_at("POST", "kuvo/sessions/ses_releases_side/delivery").is_empty(), "not to devbox's own");
}

/// Hide and reopen in the same update, before the first list can be taken. The title of the
/// manually opened tab tells us that the list from the second follow has arrived.
#[gpui::test]
fn a_panel_hidden_before_its_first_side_chat_list_still_restores_the_tabs(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_side_chat("ses_signup", "ses_selected", "Already open", false, Vec::new(), NOW - 300_000.);
    stand_in.add_side_chat("ses_signup", "ses_kept", "Also open", false, Vec::new(), NOW - 600_000.);
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
    until(cx, &workspace, |cx| workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_signup").is_some()));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_signup", window, cx));
    until(cx, &workspace, |cx| workspace.read_with(cx, |workspace, _| workspace.conversation().is_some()));
    let panel = workspace.read_with(cx, |workspace, _| workspace.panel().clone());
    let selected = Kind::SideChat(Some("ses_selected".into()));
    workspace.update(cx, |workspace, cx| {
        workspace.show_panel(selected.clone(), cx);
        workspace.toggle_panel(cx);
        assert!(!workspace.is_panel_open());
        workspace.toggle_panel(cx);
    });
    let id = tab_of(&workspace, cx, &selected);
    until(cx, &panel, |cx| panel.read_with(cx, |panel, cx| panel.tab_title(id, cx).as_deref() == Some("Already open")));
    assert_eq!(showing(&workspace, cx), Some(selected));
    let kept = Kind::SideChat(Some("ses_kept".into()));
    assert_eq!(panel.read_with(cx, |panel, _| panel.strip().unwrap().tabs().iter().filter(|tab| tab.kind == kept).count()), 1);
}

/// Beside a conversation on another of your computers, a side chat's tab opens while this
/// computer's lists are still behind (the MacBook, beta.64: "That conversation isn’t there any
/// more." in place of a side chat that was there). One that's really gone still says so. Followed
/// live, as the app follows it.
#[gpui::test]
fn a_side_chats_tab_on_another_computer_opens_before_this_computers_lists_have_it(cx: &mut TestAppContext) {
    use kuvo::conversation::{ConversationView, Problem};
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let machine = stand_in.peer_box("key_devbox").expect("the machine");
    machine.add_side_chat_example("ses_releases", "ses_releases_side", NOW - 300_000., false, None);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
    until(cx, &workspace, |cx| workspace.read_with(cx, |workspace, _| workspace.listing().computer_of("ses_releases").is_some()));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_releases", window, cx));
    until(cx, &workspace, |cx| workspace.read_with(cx, |workspace, _| workspace.conversation().is_some()));
    stand_in.setup_lists_behind();

    // What its tab shows once its computer has answered: its messages, or why there are none.
    let opened = |side: &str, cx: &mut VisualTestContext| {
        workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::SideChat(Some(side.to_owned())), cx));
        let view = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).side_chat()).expect("its tab");
        let chat = view.read_with(cx, |view, _| view.conversation().cloned()).expect("its conversation");
        let gone = |chat: &ConversationView| match chat.problem() {
            Some(Problem::Gone(why)) => Some(why.clone()),
            _ => None,
        };
        until(cx, &chat, |cx| chat.read_with(cx, |chat, _| !chat.entries().is_empty() || gone(chat).is_some()));
        chat.read_with(cx, |chat, _| (gone(chat), chat.entries().iter().any(|entry| entry.key() == "msg_side_a")))
    };
    assert_eq!(opened("ses_releases_side", cx), (None, true), "devbox has it: its answer shows");
    let asked = stand_in.seen_at("GET", "kuvo/sessions/ses_releases_side/location");
    assert!(asked.first().is_some_and(|seen| seen.path.ends_with("?computer=key_devbox")), "asked of devbox from the start: {asked:?}");
    assert_eq!(opened("ses_side_deleted", cx), (Some("That conversation isn’t there any more.".into()), false), "devbox hasn't it either");
}

/// Until `done`, waking as `entity` says it changed: what the live follow hands on. A guard, not a
/// clock the test leans on: a follow that never hands anything on ends the run, saying so, rather
/// than leaving it hanging unseen.
fn until<T: 'static>(cx: &mut VisualTestContext, entity: &Entity<T>, done: impl Fn(&mut VisualTestContext) -> bool) {
    use futures::StreamExt as _;
    let mut told = cx.notifications(entity);
    let (finished, guard) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if guard.recv_timeout(std::time::Duration::from_secs(60)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            eprintln!("the live follow handed nothing on for a minute: the test stops here");
            std::process::exit(101);
        }
    });
    let _finished = finished;
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        cx.foreground_executor().block_test(told.next());
    }
}

#[gpui::test]
fn a_bots_conversation_opens_the_panel_from_the_title_bar_and_its_side_chats_open_there(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // A side chat started beside the bot's conversation before.
    stand_in.add_side_chat_example("ses_mira", "ses_mira_side", NOW - 300_000., false, None);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_area(kuvo::area::Area::Bots, window, cx);
        workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
    });
    cx.run_until_parked();
    assert!(bounds(cx, "bot-chat-title").is_some());
    assert!(bounds(cx, "side-panel").is_none(), "closed until it's asked for");

    // The title bar's button opens it beside the bot's conversation, and closes it again.
    click(cx, "toggle-panel");
    assert!(bounds(cx, "side-panel").is_some(), "the panel beside the bot's conversation");
    assert!(bounds(cx, "new-tab").is_some());
    click(cx, "toggle-panel");
    assert!(bounds(cx, "side-panel").is_none());

    // Its activity card lists the side chat; a click opens it in the
    // panel, the bot's conversation still there.
    stand_in.set_activity_card(&[("side-chats", true)]);
    click(cx, "conversation-activity-button");
    click(cx, "activity-side-chats");
    click(cx, "activity-side-chat-ses_mira_side");
    assert!(bounds(cx, "side-panel").is_some(), "the side chat opens the panel");
    assert!(bounds(cx, "bot-chat-title").is_some(), "still in the bot's conversation");
    assert_eq!(showing(&workspace, cx), Some(Kind::SideChat(Some("ses_mira_side".into()))));
    assert!(bounds(cx, "entry-msg_side_a#3").is_some());

    // Back in Sessions, its panel is still closed.
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Sessions, window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "side-panel").is_none());
    assert_ne!(showing(&workspace, cx), Some(Kind::SideChat(Some("ses_mira_side".into()))));
}

#[gpui::test]
fn a_terminal_opens_as_a_tab_in_the_conversations_folder_and_keeps_its_shell_while_hidden(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    click(cx, "tile-terminal");
    assert!(matches!(showing(&workspace, cx), Some(Kind::Terminal(_))));
    assert_eq!(stand_in.seen_at("POST", "api/pty")[0].body, Some(json!({ "cwd": website() })), "in the conversation's folder");
    let terminal = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).terminal()).unwrap();
    stand_in.pty_print("pty_1", b"~/website $ ");
    cx.run_until_parked();
    assert!(terminal.read_with(cx, |view, _| view.screen_text().join("\n")).contains("~/website $"));

    // Another tab, and back: the same shell, what it printed meanwhile there.
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    stand_in.pty_print("pty_1", b"done\r\n");
    let tab = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().iter().find(|tab| matches!(tab.kind, Kind::Terminal(_))).map(|tab| tab.id)).unwrap();
    click(cx, &format!("panel-tab-{tab}"));
    assert_eq!(stand_in.seen_at("POST", "api/pty").len(), 1, "no second shell");
    assert!(terminal.read_with(cx, |view, _| view.screen_text().join("\n")).contains("done"));
}

#[gpui::test]
fn a_macs_box_offers_no_browser_tab_until_it_has_a_browser_of_its_own(cx: &mut TestAppContext) {
    // This Mac's box: no browser of its own to show yet, so no tile.
    {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (_workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
        cx.simulate_keystrokes("secondary-alt-0");
        cx.run_until_parked();
        assert!(bounds(cx, "tile-browser").is_none(), "never one that can't open");
    }
}

#[gpui::test]
fn a_conversation_on_a_machine_offers_that_machines_browser_from_a_macs_window(cx: &mut TestAppContext) {
    // This Mac's box has no browser to show; the conversation runs on a machine whose box has.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let machine = stand_in.peer_box("key_devbox").expect("the machine");
    machine.set_elsewhere(true);
    machine.browser_pages(json!({ "active": "P", "pages": [{ "targetId": "P", "url": "http://localhost:3000/signup", "title": "", "loading": false, "canGoBack": false, "canGoForward": false, "working": false }] }));
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_releases");
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    click(cx, "tile-browser");
    assert!(matches!(showing(&workspace, cx), Some(Kind::Browser(_))));
    let title = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).browser().unwrap().read(cx).title());
    assert_eq!(title.as_ref(), "localhost:3000", "the machine's browser, as its agents left it");
}

#[gpui::test]
fn a_lookup_while_drawing_finds_the_conversations_own_computer(cx: &mut TestAppContext) {
    // This Mac's box offers no browser; the machine the conversation runs on does. The New tab page
    // looks up the conversation's computer while it draws.
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let machine = stand_in.peer_box("key_devbox").expect("the machine");
    machine.set_elsewhere(true);
    let (_workspace, cx) = open(cx, stand_in.clone(), "ses_releases");
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    assert!(bounds(cx, "tile-browser").is_some(), "the machine's browser, not this Mac's");
}

/// The agent's reply on `machine`'s conversation `session`, showing `path` in the side panel, taken
/// as the conversation's follow would hand it over.
fn agent_shows(workspace: &Entity<Workspace>, machine: &StandIn, session: &str, id: &str, path: &str, cx: &mut VisualTestContext) {
    agent_shows_a(workspace, machine, session, id, "file", path, cx);
}

/// As `agent_shows`, of `what` ("file" or "folder"), as its box's answer names it.
fn agent_shows_a(workspace: &Entity<Workspace>, machine: &StandIn, session: &str, id: &str, what: &str, path: &str, cx: &mut VisualTestContext) {
    machine.add_message(session, json!({ "type": "assistant", "id": format!("msg_{id}"), "time": { "created": NOW, "completed": NOW + 1000.0 }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": id, "name": "kuvo-browser_show_in_panel", "state": { "status": "completed", "input": { "path": path },
            "content": [{ "type": "text", "text": format!("Sent: the {what} {path} opens in Kuvo's side panel beside this conversation, at once if the user is looking at it, or else when they come back to it.") }] } },
    ] }));
    let conversation = kuvo::conversation::read_now(&BoxClient::new(machine.clone()), session).expect("the conversation");
    let view = workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(_, view)| view.clone()).or_else(|| workspace.conversation().cloned())).expect("in view");
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
}

#[gpui::test]
fn a_file_its_agent_shows_in_the_panel_opens_beside_a_conversation_on_another_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let machine = stand_in.peer_box("key_devbox").expect("the machine");
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_releases");
    assert!(bounds(cx, "side-panel").is_none(), "closed until something's shown");
    agent_shows(&workspace, &machine, "ses_releases", "prt_notes", "/home/sam/releases/notes.md", cx);
    assert!(bounds(cx, "side-panel").is_some(), "it opens at once");
    assert_eq!(showing(&workspace, cx), Some(Kind::File("/home/sam/releases/notes.md".into())));
    // Read again (nothing new shown since): it isn't opened again over what you picked.
    click(cx, "toggle-panel");
    agent_shows(&workspace, &machine, "ses_releases", "prt_notes", "/home/sam/releases/notes.md", cx);
    assert!(bounds(cx, "side-panel").is_none(), "shown once");
}

/// The rows of the Files tree in view: each folder (whether it's open) and file, by its path.
fn tree(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Vec<(String, bool)>, Option<String>) {
    workspace.read_with(cx, |workspace, cx| {
        let files = workspace.panel().read(cx).files().expect("Files").read(cx);
        let rows = files.rows().iter().filter_map(|row| match row {
            kuvo::panel::files::Row::Folder { path, open, .. } => Some((path.clone(), *open)),
            kuvo::panel::files::Row::File { path, .. } => Some((path.clone(), false)),
            kuvo::panel::files::Row::Note { .. } => None,
        }).collect();
        (rows, files.selected().map(str::to_owned))
    })
}

/// The user's (12-04): an agent showed a folder and Files opened at the conversation's top
/// folder, the one named nowhere in sight. It opens down to it, selected, its files showing,
/// from a closed panel and from one already open on another folder.
#[gpui::test]
fn a_folder_its_agent_shows_opens_in_files_down_to_it_selected(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    let root = website();
    assert!(bounds(cx, "side-panel").is_none());
    let components = format!("{root}/src/components");
    agent_shows_a(&workspace, &stand_in, "ses_signup", "prt_components", "folder", &components, cx);
    assert!(bounds(cx, "side-panel").is_some(), "it opens at once");
    assert_eq!(showing(&workspace, cx), Some(Kind::Files));
    let (rows, selected) = tree(&workspace, cx);
    assert!(rows.contains(&(format!("{root}/src"), true)) && rows.contains(&(components.clone(), true)), "opened down to it: {rows:?}");
    assert_eq!(selected.as_deref(), Some(components.as_str()));
    assert!(bounds(cx, &format!("tree-{components}/SignupForm.tsx")).is_some(), "its files show");

    // Already open on that one: another, elsewhere in the tree.
    let workflows = format!("{root}/.github/workflows");
    agent_shows_a(&workspace, &stand_in, "ses_signup", "prt_workflows", "folder", &workflows, cx);
    let (rows, selected) = tree(&workspace, cx);
    assert!(rows.contains(&(format!("{root}/.github"), true)) && rows.contains(&(workflows.clone(), true)), "{rows:?}");
    assert_eq!(selected.as_deref(), Some(workflows.as_str()));
    assert!(bounds(cx, &format!("tree-{workflows}/ci.yml")).is_some());
}

#[gpui::test]
fn a_folder_its_agent_shows_on_another_computer_opens_scrolled_into_view(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let machine = stand_in.peer_box("key_devbox").expect("the machine");
    // Below many folders: out of sight until it's scrolled to.
    let mut top: Vec<&'static str> = (0..60).map(|n| &*Box::leak(format!("archive-{n:02}").into_boxed_str())).collect();
    top.push("notes");
    machine.put_folder("/home/sam/billing", top, vec!["README.md"]);
    machine.put_folder("/home/sam/billing/notes", vec!["drafts-1204", "old"], vec!["index.md"]);
    machine.put_folder("/home/sam/billing/notes/drafts-1204", vec![], vec!["plan.md", "rates.md"]);
    machine.put_folder("/home/sam/billing/notes/old", vec![], vec!["2025.md"]);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_releases");
    assert!(bounds(cx, "side-panel").is_none());
    let drafts = "/home/sam/billing/notes/drafts-1204";
    agent_shows_a(&workspace, &machine, "ses_releases", "prt_drafts", "folder", &format!("{drafts}/"), cx);
    assert_eq!(showing(&workspace, cx), Some(Kind::Files));
    let (rows, selected) = tree(&workspace, cx);
    assert!(rows.contains(&("/home/sam/billing/notes".into(), true)) && rows.contains(&(drafts.into(), true)), "{rows:?}");
    assert_eq!(selected.as_deref(), Some(drafts));
    assert!(bounds(cx, &format!("tree-{drafts}")).is_some(), "scrolled into view");
    assert!(bounds(cx, &format!("tree-{drafts}/plan.md")).is_some(), "its files show");
    assert!(bounds(cx, "tree-/home/sam/billing/archive-00").is_none(), "scrolled past the top");
    assert!(machine.seen_at("GET", "kuvo/folders").iter().any(|seen| seen.path.contains("drafts-1204")), "read on its own computer");

    // Already open, scrolled back to its top: another folder, further down, is scrolled to.
    click(cx, &format!("tree-{drafts}"));
    workspace.update(cx, |workspace, cx| workspace.panel().update(cx, |panel, cx| panel.reveal_folder("/home/sam/billing", cx)));
    cx.run_until_parked();
    assert!(bounds(cx, "tree-/home/sam/billing/archive-00").is_some(), "the top folder shown: scrolled to its top");
    let old = "/home/sam/billing/notes/old";
    agent_shows_a(&workspace, &machine, "ses_releases", "prt_old", "folder", old, cx);
    let (_, selected) = tree(&workspace, cx);
    assert_eq!(selected.as_deref(), Some(old));
    assert!(bounds(cx, &format!("tree-{old}/2025.md")).is_some(), "scrolled into view, its files showing");
    assert!(bounds(cx, "tree-/home/sam/billing/archive-00").is_none());
}

/// A folder shown before the conversation's folder is known is held until it is, however often
/// the tree is told there's none yet.
#[gpui::test]
fn a_folder_shown_before_the_place_is_known_opens_once_it_is(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in);
    let files = cx.new(|cx| kuvo::panel::FilesView::new(client, false, cx));
    let root = website();
    let components = format!("{root}/src/components");
    files.update(cx, |files, cx| {
        files.set_place(None, true, cx);
        files.reveal(&components, cx);
        files.set_place(None, true, cx);
        files.set_place(Some(kuvo::panel::Place { directory: root.clone(), session: Some("ses_signup".into()) }), true, cx);
    });
    cx.run_until_parked();
    files.read_with(cx, |files, _| {
        assert_eq!(files.selected(), Some(components.as_str()));
        assert!(files.rows().iter().any(|row| matches!(row, kuvo::panel::files::Row::Folder { path, open: true, .. } if *path == components)));
        assert!(files.rows().iter().any(|row| matches!(row, kuvo::panel::files::Row::File { path, .. } if path.ends_with("components/Button.tsx"))));
    });
}

#[gpui::test]
fn a_bots_panel_starts_on_its_files_not_on_changes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Changes, cx));
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_area(kuvo::area::Area::Bots, window, cx);
        workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
    });
    cx.run_until_parked();
    click(cx, "toggle-panel");
    assert_eq!(showing(&workspace, cx), Some(Kind::Files), "a bot's work isn't a project's changes");
}

#[gpui::test]
fn a_machines_browser_opens_as_a_tab_named_after_its_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_pages(json!({ "active": "P", "pages": [{ "targetId": "P", "url": "http://localhost:3000/signup", "title": "", "loading": false, "canGoBack": false, "canGoForward": false, "working": false }] }));
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    click(cx, "tile-browser");
    assert!(matches!(showing(&workspace, cx), Some(Kind::Browser(_))));
    assert!(workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).browser()).is_some());
    let tab = tab_of(&workspace, cx, &Kind::Browser(0));
    let title = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).browser().unwrap().read(cx).title());
    assert_eq!(title.as_ref(), "localhost:3000", "its tab is named as the page is");
    assert!(bounds(cx, &format!("panel-tab-{tab}")).is_some());
}

fn blank_page(id: &str, panel_tab: Option<&str>) -> serde_json::Value {
    let mut page = json!({ "targetId": id, "url": "about:blank", "title": "", "loading": false, "canGoBack": false, "canGoForward": false, "working": false });
    if let Some(tab) = panel_tab {
        page["panelTab"] = json!(tab);
    }
    page
}

fn page_at(id: &str, panel_tab: &str, url: &str, title: &str) -> serde_json::Value {
    json!({
        "targetId": id, "panelTab": panel_tab, "url": url, "title": title,
        "loading": false, "canGoBack": false, "canGoForward": false, "working": false
    })
}

#[gpui::test]
fn an_html_file_from_a_conversation_opens_as_a_page_in_the_browser_and_text_stays_in_the_editor(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    stand_in.browser_pages(json!({ "active": "A", "pages": [blank_page("A", None)] }));
    let root = website();
    let html = format!("{root}/index.html");
    let htm = format!("{root}/page.HTM");
    let txt = format!("{root}/notes.txt");
    stand_in.put_file(&html, b"<!doctype html><title>Page</title><h1>Hello</h1>".to_vec());
    stand_in.put_file(&htm, b"<!doctype html><title>Page two</title><h1>Hello</h1>".to_vec());
    stand_in.put_file(&txt, b"plain text\n".to_vec());
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&html, window, cx));
    cx.run_until_parked();
    assert!(matches!(showing(&workspace, cx), Some(Kind::Browser(_))));
    assert!(workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file()).is_none());
    let created = stand_in.browser_sent_of("Kuvo.newPreviewTab");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["path"], json!(html));
    assert!(stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty(), "a preview never opens in a normal profile tab");
    let tab = created[0]["tab"].as_str().expect("preview tab id").to_owned();
    let html_url = kuvo_box::pictures::file_uri(&html);
    stand_in.browser_pages(json!({ "active": "P", "pages": [blank_page("A", None), page_at("P", &tab, &html_url, "Page")] }));
    cx.run_until_parked();
    let browser = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).browser()).expect("the browser tab");
    assert_eq!(browser.read_with(cx, |view, _| view.state()), BrowserState::Open);
    assert_eq!(browser.read_with(cx, |view, _| view.page().map(|page| (page.target_id.clone(), page.url.clone()))), Some(("P".into(), html_url)));
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty(), "the preview tab loads the file itself");

    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&htm, window, cx));
    cx.run_until_parked();
    assert!(matches!(showing(&workspace, cx), Some(Kind::Browser(_))));
    let created = stand_in.browser_sent_of("Kuvo.newPreviewTab");
    assert_eq!(created.len(), 2);
    let tab = created[1]["tab"].as_str().expect("preview tab id").to_owned();
    let htm_url = kuvo_box::pictures::file_uri(&htm);
    stand_in.browser_pages(json!({ "active": "Q", "pages": [blank_page("A", None), blank_page("P", Some("old")), page_at("Q", &tab, &htm_url, "Page two")] }));
    cx.run_until_parked();
    assert_eq!(browser.read_with(cx, |view, _| view.page().map(|page| (page.target_id.clone(), page.url.clone()))), Some(("Q".into(), htm_url)));
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty());

    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&txt, window, cx));
    cx.run_until_parked();
    assert_eq!(showing(&workspace, cx), Some(Kind::File(txt.clone())));
    assert_eq!(stand_in.browser_sent_of("Kuvo.newPreviewTab").len(), 2, "text stays out of the browser");
    let file = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file()).expect("the file tab");
    assert!(matches!(file.read_with(cx, |file, _| file.read().clone()), Load::Ready(Shown::Text { .. })));
}

#[gpui::test]
fn an_html_file_stays_in_the_file_viewer_where_the_computer_has_no_browser_view(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let root = website();
    let html = format!("{root}/index.html");
    stand_in.put_file(&html, b"<!doctype html><h1>Hello</h1>".to_vec());
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&html, window, cx));
    cx.run_until_parked();
    assert_eq!(showing(&workspace, cx), Some(Kind::File(html.clone())));
    let file = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file()).expect("the file tab");
    assert!(matches!(file.read_with(cx, |file, _| file.read().clone()), Load::Ready(Shown::Text { .. })));
    assert!(stand_in.browser_sent().is_empty());
}

#[gpui::test]
fn an_html_path_the_box_does_not_confirm_as_a_regular_file_stays_in_the_file_viewer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    stand_in.browser_pages(json!({ "active": "A", "pages": [blank_page("A", None)] }));
    let root = website();
    let folder = format!("{root}/folder.html");
    let missing = format!("{root}/missing.html");
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    for path in [folder.as_str(), missing.as_str()] {
        workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(path, window, cx));
        cx.run_until_parked();
        assert_eq!(showing(&workspace, cx), Some(Kind::File(path.to_owned())));
        assert!(workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).browser()).is_none());
    }
    assert!(stand_in.browser_sent_of("Kuvo.newPreviewTab").is_empty());
}

#[gpui::test]
fn a_unc_html_path_never_opens_as_a_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    stand_in.browser_pages(json!({ "active": "A", "pages": [blank_page("A", None)] }));
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    for path in [r"\\server\share\page.html", r"//server/share/page.html", r"/\server\share\page.html", r"\/server/share\page.html"] {
        workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(path, window, cx));
        cx.run_until_parked();
        assert_eq!(showing(&workspace, cx), Some(Kind::File(path.into())));
        let has_browser_tab = workspace.read_with(cx, |workspace, cx| {
            workspace.panel().read(cx).strip().is_some_and(|strip| strip.tabs().iter().any(|tab| matches!(tab.kind, Kind::Browser(_))))
        });
        assert!(!has_browser_tab, "{path} never opens a browser tab");
    }
    assert!(stand_in.browser_sent().is_empty());
}

#[gpui::test]
fn a_preview_reconnecting_while_created_retries_as_a_preview(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    stand_in.browser_pages(json!({ "active": "A", "pages": [blank_page("A", None)] }));
    let root = website();
    let html = format!("{root}/index.html");
    stand_in.put_file(&html, b"<!doctype html><title>Page</title><h1>Hello</h1>".to_vec());
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&html, window, cx));
    cx.run_until_parked();
    let created = stand_in.browser_sent_of("Kuvo.newPreviewTab");
    assert_eq!(created.len(), 1);
    let tab = created[0]["tab"].as_str().expect("preview tab id").to_owned();
    assert!(stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty());

    stand_in.browser_end(None);
    cx.run_until_parked();
    let created = stand_in.browser_sent_of("Kuvo.newPreviewTab");
    assert_eq!(created.len(), 2, "the reconnect retries the preview");
    assert_eq!(created[1]["tab"], json!(tab));
    assert_eq!(created[1]["path"], json!(html));
    assert!(stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty(), "never a normal tab");
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty());

    let url = kuvo_box::pictures::file_uri(&html);
    stand_in.browser_pages(json!({ "active": "P", "pages": [blank_page("A", None), page_at("P", &tab, &url, "Page")] }));
    cx.run_until_parked();
    assert!(matches!(showing(&workspace, cx), Some(Kind::Browser(_))));
    let browser = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).browser()).expect("the browser tab");
    assert_eq!(browser.read_with(cx, |view, _| view.state()), BrowserState::Open);
    assert_eq!(browser.read_with(cx, |view, _| view.page().map(|page| page.target_id.clone())), Some("P".into()));
    assert!(stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty());
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty());
}

#[gpui::test]
fn a_preview_that_fails_while_created_opens_in_the_file_viewer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    stand_in.browser_pages(json!({ "active": "A", "pages": [blank_page("A", None)] }));
    let root = website();
    let html = format!("{root}/index.html");
    stand_in.put_file(&html, b"<!doctype html><title>Page</title><h1>Hello</h1>".to_vec());
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&html, window, cx));
    cx.run_until_parked();
    assert_eq!(stand_in.browser_sent_of("Kuvo.newPreviewTab").len(), 1);

    stand_in.browser_running(false);
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(showing(&workspace, cx), Some(Kind::File(html.clone())));
    let file = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file()).expect("the file tab");
    assert!(matches!(file.read_with(cx, |file, _| file.read().clone()), Load::Ready(Shown::Text { .. })));
    assert!(stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty(), "never a normal tab");
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty());
}

#[gpui::test]
fn markdown_files_open_rendered_with_tables_pictures_code_and_a_remembered_source_switch(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let root = website();
    let path = format!("{root}/guide.md");
    stand_in.put_file(&path, b"# Guide\n\n| Name | Count |\n|---|---|\n| Apples | 3 |\n\n![Plot](plot.png)\n\n```rust\nfn main() {}\n```\n".to_vec());
    stand_in.put_file(&format!("{root}/plot.png"), preview_png());
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&path, window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "file-markdown").is_some(), "Markdown opens rendered");
    assert!(bounds(cx, "file-markdown-table").is_some());
    assert!(bounds(cx, "file-markdown-picture").is_some());
    assert!(bounds(cx, "file-markdown-code").is_some());
    assert!(!stand_in.seen_at("GET", "kuvo/file").is_empty(), "relative image read from its computer");
    click(cx, "file-source");
    assert!(bounds(cx, "file-source-view").is_some());
    assert!(bounds(cx, "file-markdown").is_none());
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&format!("{root}/README.md"), window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "file-source-view").is_some(), "choice follows the file kind");
    click(cx, "file-rendered");
    assert!(bounds(cx, "file-markdown").is_some());
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&path, window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "file-markdown-table").is_some(), "returning to the first tab uses the new choice");
}

/// Drags across file `file`'s text from the start of `from` to the end of the first `to` after it,
/// as a pointer does.
fn drag_across(cx: &mut VisualTestContext, file: &Entity<kuvo::panel::FileView>, from: &str, to: &str) {
    let (start, end) = file.read_with(cx, |file, cx| {
        let units = file.units(cx);
        let unit = units.iter().find(|unit| unit.text.contains(from) && unit.text.contains(to)).unwrap_or_else(|| panic!("{from:?}…{to:?} isn't in {units:?}"));
        let id = kuvo_ui::selection::UnitId::new("file", unit.path.as_slice());
        let at = unit.text.find(from).unwrap();
        let end = unit.text[at..].find(to).unwrap() + at + to.len();
        let point = |offset: usize| file.selection().point_for(&id, offset).expect("drawn");
        (point(at), point(end))
    });
    // (Just left of the first glyph: where it starts.)
    let start = point(start.x - px(1.), start.y);
    let modifiers = Modifiers::default();
    cx.simulate_mouse_down(start, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(end, Some(MouseButton::Left), modifiers);
    cx.simulate_mouse_up(end, MouseButton::Left, modifiers);
    cx.run_until_parked();
}

fn copied(cx: &mut VisualTestContext) -> Option<String> {
    cx.simulate_keystrokes("secondary-c");
    cx.read_from_clipboard().and_then(|item| item.text())
}

/// The user's (12-01): a file opened in the side panel couldn't be selected, so nothing in it could
/// be copied. Its text is dragged across and copied (⌘C) as a conversation's is, rendered or as
/// code, and ⌘A takes all of it.
#[gpui::test]
fn a_files_text_in_the_panel_is_selected_and_copied(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let path = format!("{}/steps.md", website());
    stand_in.put_file(&path, b"# Steps\n\nMake the request with the key below.\n\n```sh\nopenssl req -new -key server.key\n```\n".to_vec());
    let (workspace, cx) = open(cx, stand_in, "ses_signup");
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&path, window, cx));
    cx.run_until_parked();
    let file = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).file().expect("the file's tab"));
    assert!(bounds(cx, "file-markdown").is_some(), "rendered");

    drag_across(cx, &file, "the key", "below.");
    assert_eq!(copied(cx).as_deref(), Some("the key below."));
    // Its code block too.
    drag_across(cx, &file, "openssl", "server.key");
    assert_eq!(copied(cx).as_deref(), Some("openssl req -new -key server.key"));
    // ⌘A: all of it.
    cx.simulate_keystrokes("secondary-a");
    assert_eq!(copied(cx).as_deref(), Some("Steps\n\nMake the request with the key below.\n\nopenssl req -new -key server.key"));

    // As its source, a file of code.
    click(cx, "file-source");
    assert!(bounds(cx, "file-source-view").is_some());
    drag_across(cx, &file, "```sh", "openssl req");
    assert_eq!(copied(cx).as_deref(), Some("```sh\nopenssl req"));
}

fn preview_png() -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(40, 30).write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

#[gpui::test]
fn files_show_tables_pictures_limits_and_unknown_kinds(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let root = website();
    for (name, bytes) in [
        ("data.csv", b"Fruit,Count\n\"Apples, green\",3\nPears,7\n".to_vec()),
        ("data.tsv", b"Fruit\tCount\nApples\t3\n".to_vec()),
        ("meta.json", br#"{"a":1,"b":2}"#.to_vec()),
        ("page.pdf", b"%PDF-1.4".to_vec()),
        ("big.md", "# Heading\n\n".repeat(2000).into_bytes()),
        ("too-big.txt", vec![b'a'; 2 * 1024 * 1024 + 1]),
        ("plot.png", preview_png()),
        ("raw.bin", vec![0, 1, 2, 3]),
    ] {
        stand_in.put_file(&format!("{root}/{name}"), bytes);
    }
    let (workspace, cx) = open(cx, stand_in, "ses_signup");
    for (name, selector) in [
        ("data.csv", "file-table-table"),
        ("data.tsv", "file-table-table"),
        ("meta.json", "file-json"),
        ("page.pdf", "file-pdf-open"),
        ("big.md", "file-capped"),
        ("too-big.txt", "file-capped"),
        ("plot.png", "file-picture"),
        ("raw.bin", "file-unknown"),
    ] {
        workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&format!("{root}/{name}"), window, cx));
        cx.run_until_parked();
        assert!(bounds(cx, selector).is_some(), "{name} shows {selector}");
    }
}

#[gpui::test]
fn the_open_file_refreshes_after_a_disk_change_and_stops_reading_when_hidden(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::yours::init(None, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let path = format!("{}/refresh.md", website());
    stand_in.put_file(&path, b"# Changes\n".to_vec());
    let client = BoxClient::new(stand_in.clone());
    let asked = path.clone();
    let window = cx.add_window(move |_, cx| {
        let tree = cx.new(|cx| kuvo::panel::FilesView::new(client.clone(), true, cx));
        let mut view = kuvo::panel::FileView::new(client, true, asked, tree, cx);
        view.set_place(None, true, cx);
        view
    });
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.run_until_parked();
    assert!(bounds(cx, "file-markdown").is_some());
    assert!(bounds(cx, "file-markdown-table").is_none());
    stand_in.put_file(&path, b"| Before | After |\n|---|---|\n| One | Two |\n".to_vec());
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    cx.run_until_parked();
    assert!(bounds(cx, "file-markdown-table").is_some(), "the new document is drawn without reopening");
    view.update(cx, |view, cx| view.set_place(None, false, cx));
    let reads = stand_in.seen_at("GET", "kuvo/file/text").len();
    cx.executor().advance_clock(std::time::Duration::from_secs(15));
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("GET", "kuvo/file/text").len(), reads, "hidden tabs don't keep reading");
}

#[gpui::test]
fn an_illustration_that_arrives_after_the_document_appears_without_changing_the_document(cx: &mut TestAppContext) {
    use gpui::AppContext as _;
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::yours::init(None, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let root = website();
    let path = format!("{root}/late.md");
    stand_in.put_file(&path, b"# Chart\n\n![Plot](late.png)\n".to_vec());
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |_, cx| {
        let tree = cx.new(|cx| kuvo::panel::FilesView::new(client.clone(), true, cx));
        let mut view = kuvo::panel::FileView::new(client, true, path, tree, cx);
        view.set_place(None, true, cx);
        view
    });
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.run_until_parked();
    assert!(bounds(cx, "file-markdown").is_some());
    assert!(bounds(cx, "file-markdown-picture").is_none());
    stand_in.put_file(&format!("{root}/late.png"), preview_png());
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    cx.run_until_parked();
    assert!(bounds(cx, "file-markdown-picture").is_some());
    click(cx, "file-source");
    let reads = stand_in.seen_at("GET", "kuvo/file").len();
    cx.executor().advance_clock(std::time::Duration::from_secs(10));
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("GET", "kuvo/file").len(), reads, "no illustration reads while looking at Source");
    click(cx, "file-rendered");
    assert!(bounds(cx, "file-markdown-picture").is_some());
}

#[gpui::test]
fn a_wide_table_reports_its_preview_limit_but_not_when_full_source_is_visible(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let root = website();
    let path = format!("{root}/wide.csv");
    let row = (0..35).map(|i| format!("Column {i}")).collect::<Vec<_>>().join(",");
    stand_in.put_file(&path, format!("{row}\n{row}\n").into_bytes());
    let (workspace, cx) = open(cx, stand_in, "ses_signup");
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(&path, window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "file-table-table").is_some());
    assert!(bounds(cx, "file-capped").is_some());
    click(cx, "file-source");
    assert!(bounds(cx, "file-source-view").is_some());
    assert!(bounds(cx, "file-capped").is_none(), "the source itself fits");
    click(cx, "file-rendered");
    assert!(bounds(cx, "file-capped").is_some());
}

#[gpui::test]
fn browser_plus_opens_a_blank_tab_ready_to_type_without_a_thumbnail(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    let inbox = page_at("P", "one", "https://example.test/", "Inbox");
    stand_in.browser_pages(json!({"active":"P","pages":[inbox]}));
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Browser(0), cx));
    cx.run_until_parked();
    let plus = bounds(cx, "browser-new-tab").expect("a + after the last preview");
    let preview = bounds(cx, "browser-preview-P").expect("the existing page");
    assert_eq!(plus.size, preview.size);
    assert_eq!(plus.left(), preview.left());
    assert!(plus.top() >= bounds(cx, "caption-P").unwrap().bottom());
    click(cx, "browser-new-tab");
    let created = stand_in.browser_sent_of("Kuvo.newPanelTab");
    assert_eq!(created.len(), 1, "the + creates a browser tab directly");
    let tab = created[0]["tab"].as_str().unwrap();
    let browser = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).browser().unwrap());
    let address = browser.read_with(cx, |view, _| view.address().clone());
    for ready in [false, true] {
        if ready {
            stand_in.browser_pages(json!({"active":"N","pages":[inbox, blank_page("N", Some(tab))]}));
            cx.run_until_parked();
            assert_eq!(browser.read_with(cx, |view, _| view.page().unwrap().target_id.clone()), "N");
        }
        assert!(bounds(cx, "browser-bar").is_some());
        assert!(bounds(cx, "browser-overview").is_none());
        assert!(bounds(cx, "browser-tab-N").is_none());
        assert!(cx.update(|window, cx| address.focus_handle(cx).is_focused(window)));
        assert!(address.read_with(cx, |field, _| field.text().is_empty()));
    }
    cx.simulate_input("example.test/new");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = stand_in.browser_sent_of("Kuvo.go");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["targetId"], "N");
    assert_eq!(sent[0]["input"], "example.test/new");
    assert_eq!(stand_in.browser_sent_of("Kuvo.newPanelTab").len(), 1);
}

#[gpui::test]
fn browser_plus_keeps_an_early_search_for_its_own_tab(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    let placeholder = json!({"targetId":"P","url":"about:blank","placeholder":true});
    stand_in.browser_pages(json!({"active":"P","pages":[placeholder]}));
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Browser(0), cx));
    cx.run_until_parked();
    click(cx, "browser-new-tab");
    cx.simulate_input("weather tomorrow");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty());
    let created = stand_in.browser_sent_of("Kuvo.newPanelTab");
    assert_eq!(created.len(), 1);
    let tab = created[0]["tab"].as_str().unwrap();
    stand_in.browser_pages(json!({"active":"P","pages":[placeholder, blank_page("N", Some(tab))]}));
    cx.run_until_parked();
    let sent = stand_in.browser_sent_of("Kuvo.go");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["targetId"], "N");
    assert_eq!(sent[0]["input"], "weather tomorrow");
}

#[gpui::test]
fn browser_overview_keeps_long_titles_and_the_close_button_inside_the_panel(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    stand_in.browser_icon("example.test", preview_png());
    let title = ["مكتبة الكتب المصورة 📚"; 10].join(" ");
    let word = "Archive".repeat(40);
    let mut pinned = page_at("P", "one", "https://books.example/", &title);
    pinned["pinned"] = json!(true);
    let mut waiting = page_at("Q", "two", "https://www.example.test/archive", &word);
    waiting["loading"] = json!(true);
    stand_in.browser_pages(json!({"active":"P","pages":[pinned, waiting]}));
    let (workspace, cx) = open_tall(cx, stand_in.clone(), "ses_signup");
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Browser(0), cx));
    cx.run_until_parked();
    for width in [540., 320.] {
        workspace.update(cx, |workspace, cx| {
            workspace.start_resize(px(0.), cx);
            workspace.resize_to(workspace.panel_width() - px(width), px(1280.), cx);
            workspace.end_resize(cx);
        });
        cx.run_until_parked();
        let panel = bounds(cx, "side-panel").unwrap();
        assert_eq!(panel.size.width, px(width));
        for id in ["browser-overview", "browser-tab-P", "browser-tab-Q", "browser-new-tab", "preview-address-Q", "preview-icon-Q"] {
            let row = bounds(cx, id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(row.left() >= panel.left() && row.right() <= panel.right(), "{id}: {row:?} in {panel:?}");
        }
        for tab in ["P", "Q"] {
            let tile = bounds(cx, &format!("browser-preview-{tab}")).unwrap();
            let caption = bounds(cx, &format!("caption-{tab}")).unwrap();
            assert_eq!((caption.left(), caption.right()), (tile.left(), tile.right()));
            let label = bounds(cx, &format!("caption-{tab}-label")).unwrap();
            assert!(label.left() > caption.left() && label.right() < caption.right());
            cx.simulate_mouse_move(tile.center(), None, Modifiers::default());
            cx.run_until_parked();
            let close = bounds(cx, &format!("close-{tab}")).unwrap();
            assert!(close.top() > tile.top() && close.right() < tile.right());
        }
    }
    for (tab, name) in [("Q", word), ("P", title)] {
        let caption = bounds(cx, &format!("caption-{tab}")).unwrap();
        cx.simulate_mouse_move(caption.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        let tip = bounds(cx, &format!("tooltip-{name}")).expect("the complete title");
        assert!(tip.left() >= px(0.) && tip.right() <= px(1280.), "{tip:?}");
        assert!(tip.size.height > caption.size.height, "the title wraps: {tip:?}");
    }
    assert_eq!(stand_in.seen_at("GET", "kuvo/browser/icons/example.test").len(), 1);
    click(cx, "close-P");
    assert_eq!(stand_in.browser_sent_of("Kuvo.closeTab").len(), 1);
    assert!(bounds(cx, "browser-overview").is_some());
    click(cx, "caption-Q-label");
    assert_eq!(stand_in.browser_sent_of("Kuvo.view").last().unwrap()["targetId"], "Q");
}

#[gpui::test]
fn browser_overview_uses_one_panel_tab_and_opens_only_the_selected_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    let pages = json!({"active":"P","pages":[
        {"targetId":"P","panelTab":"one","title":"Inbox","url":"https://example.test/","pinned":true},
        {"targetId":"Q","panelTab":"two","title":"Archive","url":"https://example.test/archive"}
    ]});
    stand_in.browser_pages(pages.clone());
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    click(cx, "tile-browser");
    assert!(bounds(cx, "browser-overview").is_some());
    assert!(stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty());
    click(cx, "browser-tab-Q");
    let shown = stand_in.browser_sent_of("Kuvo.view");
    assert_eq!(shown.last().unwrap()["targetId"], "Q");
    assert_eq!(shown.last().unwrap()["session"], "ses_signup");
    click(cx, "browser-overview-button");
    assert!(bounds(cx, "browser-overview").is_some());
    workspace.update(cx, |workspace, cx| {
        workspace
            .panel()
            .update(cx, |panel, cx| panel.open(Kind::Browser(0), cx))
    });
    cx.run_until_parked();
    assert_eq!(
        workspace.read_with(cx, |workspace, cx| workspace
            .panel()
            .read(cx)
            .strip()
            .unwrap()
            .tabs()
            .iter()
            .filter(|tab| matches!(tab.kind, Kind::Browser(_)))
            .count()),
        1
    );
    let tab = tab_of(&workspace, cx, &Kind::Browser(0));
    workspace.update(cx, |workspace, cx| {
        workspace.panel().update(cx, |panel, cx| panel.close(tab, cx))
    });
    cx.run_until_parked();
    assert!(stand_in.browser_sent_of("Kuvo.closePanelTab").is_empty());
    assert!(stand_in.browser_sent_of("Kuvo.closeTab").is_empty());
}

#[gpui::test]
fn browser_search_targets_its_new_page_once_and_follows_only_its_own_agent(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    stand_in.browser_pages(json!({"active":"A","pages":[{"targetId":"A","url":"about:blank","placeholder":true}]}));
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-0");
    cx.run_until_parked();
    let field = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).search().clone());
    let input = "https://example.test/";
    field.update(cx, |_, cx| cx.emit(kuvo_ui::TextFieldEvent::Submit(input.into())));
    cx.run_until_parked();
    let created = stand_in.browser_sent_of("Kuvo.newPanelTab");
    assert_eq!(created.len(), 1);
    let id = created[0]["tab"].as_str().unwrap();
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty());
    let agent = "https://example.test/agent";
    for (active, target, url) in [
        ("P", "P", "about:blank"), ("P", "P", "about:blank"),
        ("B", "P", "about:blank"), ("Q", "P", "about:blank"),
        ("A", "P", "about:blank"), ("A", "A", agent), ("B", "A", agent),
    ] {
        stand_in.browser_pages(json!({"active":active,"pages":[
            {"targetId":"A","session":"ses_signup","url":url},
            {"targetId":"B","session":"ses_other","url":"https://example.test/other"},
            {"targetId":"Q","panelTab":"another","url":"https://example.test/borrowed"},
            {"targetId":"P","panelTab":id,"url":"about:blank"}
        ]}));
        cx.run_until_parked();
        let shown = stand_in.browser_sent_of("Kuvo.view");
        assert_eq!(shown.last().unwrap()["targetId"], target);
        assert_eq!(shown.last().unwrap()["follow"], true);
    }
    assert_eq!(stand_in.browser_sent_of("Kuvo.view").len(), 2);
    stand_in.browser_end(None);
    cx.run_until_parked();
    let shown = stand_in.browser_sent_of("Kuvo.view");
    assert_eq!(shown.len(), 3);
    assert_eq!(shown[2]["targetId"], "A");
    assert_eq!(shown[2]["follow"], true);
    let commands = stand_in.browser_sent_of("Kuvo.go");
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["targetId"], "P");
    assert_eq!(commands[0]["input"], input);
}

/// The right click's menu on the tab numbered `tab`.
fn tab_menu(cx: &mut VisualTestContext, tab: u64) {
    let at = bounds(cx, &format!("panel-tab-{tab}")).expect("its tab").center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
}

fn tabs(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Kind> {
    workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().iter().map(|tab| tab.kind.clone()).collect())
}

#[gpui::test]
fn a_tabs_menu_closes_it_the_others_or_all_as_closing_each_does(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_side_chat_example("ses_signup", "ses_side", NOW - 300_000., false, None);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    let put_away = |stand_in: &StandIn| BoxClient::new(stand_in.clone()).side_chats("ses_signup").unwrap().sides.iter().any(|each| each.session == "ses_side" && each.archived);
    let open_all = |cx: &mut VisualTestContext| {
        workspace.update(cx, |workspace, cx| {
            for kind in [Kind::SideChat(Some("ses_side".into())), Kind::Terminal(0), Kind::Files, Kind::Changes] {
                workspace.show_panel(kind, cx);
            }
        });
        cx.run_until_parked();
    };
    open_all(cx);
    // (The panel over the window: every tab is in the strip whole.)
    click(cx, "panel-fill");
    let terminal = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).strip().unwrap().tabs().iter().find(|tab| matches!(tab.kind, Kind::Terminal(_))).map(|tab| tab.id)).expect("a terminal");
    click(cx, &format!("panel-tab-{terminal}"));
    // Something runs in it.
    let shell = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).terminal()).unwrap().downgrade();
    stand_in.pty_print("pty_1", b"$ bun dev\r\nlistening on 3000\r\n");
    let changes = tab_of(&workspace, cx, &Kind::Changes);
    click(cx, &format!("panel-tab-{changes}"));

    // Close, on a tab that isn't the one showing: that one goes, and what shows stays.
    let files = tab_of(&workspace, cx, &Kind::Files);
    tab_menu(cx, files);
    assert_eq!(showing(&workspace, cx), Some(Kind::Changes), "a right click opens its menu, not the tab");
    click(cx, "menu-item-Close");
    assert!(!tabs(&workspace, cx).contains(&Kind::Files));
    assert_eq!(showing(&workspace, cx), Some(Kind::Changes));

    // Close Others keeps the one pressed, and shows it: its shell goes on.
    tab_menu(cx, terminal);
    click(cx, "menu-item-Close Others");
    assert!(matches!(tabs(&workspace, cx)[..], [Kind::Terminal(_)]), "{:?}", tabs(&workspace, cx));
    assert!(matches!(showing(&workspace, cx), Some(Kind::Terminal(_))));
    assert!(shell.upgrade().expect("the same terminal").read_with(cx, |view, _| view.screen_text().join("\n")).contains("listening on 3000"));
    assert!(put_away(&stand_in), "a side chat is put away, as its own × does");

    // Alone, there are no others: that row does nothing, and leaves the menu there.
    tab_menu(cx, terminal);
    click(cx, "menu-item-Close Others");
    assert!(bounds(cx, "menu-item-Close All").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(bounds(cx, "menu-item-Close All").is_none());

    // Close All, the running terminal among them: the New tab page is left, and the panel stays.
    open_all(cx);
    tab_menu(cx, terminal);
    click(cx, "menu-item-Close All");
    assert_eq!(tabs(&workspace, cx), [Kind::New]);
    assert!(bounds(cx, "new-tab").is_some() && bounds(cx, "panel-filled").is_some());
    assert!(shell.upgrade().is_none(), "the terminal ended with its tab");
}

#[gpui::test]
fn the_panel_fills_the_window_and_goes_back_to_the_width_it_had(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    let edge = bounds(cx, "panel-edge").unwrap().center();
    cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(point(edge.x - px(60.), edge.y), Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(point(edge.x - px(60.), edge.y), MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let had = bounds(cx, "side-panel").unwrap();
    let content = bounds(cx, "workspace-content").unwrap();

    // All that's beside the sidebar, which stays, and the title bar over it.
    click(cx, "panel-fill");
    let filled = bounds(cx, "panel-filled").expect("it fills the window");
    assert_eq!((filled.left(), filled.top(), filled.right(), filled.bottom()), (content.left(), content.top(), px(1280.), content.bottom()));
    assert!(bounds(cx, "composer-card").is_none(), "what it covers isn't there to be clicked or typed in");
    assert!(bounds(cx, "panel-edge").is_none(), "no edge to drag");
    assert!(bounds(cx, "change-Staged:src/components/SignupForm.tsx").is_some(), "the same tab");
    click(cx, "panel-fill");
    assert_eq!(bounds(cx, "side-panel").unwrap(), had);
    assert!(bounds(cx, "composer-card").is_some());

    // By its keys, closed: it opens over the window, and what's typed goes on where it did after.
    click(cx, "panel-close");
    let field = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_keystrokes("secondary-alt-enter");
    cx.run_until_parked();
    assert!(bounds(cx, "panel-filled").is_some());
    cx.simulate_input("lost?");
    assert!(field.read_with(cx, |field, _| field.text().is_empty()), "nothing is typed in what isn't seen");
    cx.simulate_keystrokes("secondary-alt-enter");
    cx.run_until_parked();
    assert_eq!(bounds(cx, "side-panel").unwrap(), had);
    cx.simulate_input("hello");
    assert_eq!(field.read_with(cx, |field, _| field.text().to_owned()), "hello");

    // The last tab closed leaves the New tab page, as large; the panel closed, the conversation is back.
    click(cx, "panel-fill");
    let changes = tab_of(&workspace, cx, &Kind::Changes);
    click(cx, &format!("panel-tab-close-{changes}"));
    assert!(bounds(cx, "new-tab").is_some() && bounds(cx, "panel-filled").is_some());
    click(cx, "panel-close");
    assert!(bounds(cx, "composer-card").is_some());
    click(cx, "toggle-panel");
    assert_eq!(bounds(cx, "side-panel").unwrap(), had, "and opened again it's beside it");

    // Another conversation is what was asked for: it's shown, and so is this one again.
    click(cx, "panel-fill");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_limits", window, cx));
    cx.run_until_parked();
    assert!(!workspace.read_with(cx, |workspace, _| workspace.is_panel_filled()));
    assert!(bounds(cx, "composer-card").is_some());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    assert_eq!(bounds(cx, "side-panel").unwrap(), had);

    // The same one picked in the sidebar: the panel makes way for it. (Tall enough to have its row.)
    cx.simulate_resize(size(px(1280.), px(1200.)));
    click(cx, "panel-fill");
    click(cx, "session-project-ses_signup");
    assert_eq!(bounds(cx, "side-panel").map(|panel| panel.size.width), Some(had.size.width));
    assert!(bounds(cx, "composer-card").is_some());
}

#[gpui::test]
fn in_a_narrow_window_the_filled_panel_leaves_nothing_beside_it_but_the_sidebar(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_signup");
    cx.simulate_resize(size(px(740.), px(760.)));
    cx.simulate_keystrokes("secondary-alt-i");
    cx.run_until_parked();
    let had = bounds(cx, "panel-sheet").unwrap();
    click(cx, "panel-fill");
    let (sheet, content) = (bounds(cx, "panel-sheet").unwrap(), bounds(cx, "workspace-content").unwrap());
    assert_eq!((sheet.left(), sheet.right()), (content.left(), px(740.)));
    assert!(bounds(cx, "panel-scrim").is_none());
    // The window made wide meanwhile: still over all of it, and beside the conversation after.
    cx.simulate_resize(size(px(1280.), px(820.)));
    cx.run_until_parked();
    assert_eq!(bounds(cx, "panel-filled").unwrap().right(), px(1280.));
    cx.simulate_resize(size(px(740.), px(760.)));
    cx.run_until_parked();
    click(cx, "panel-fill");
    assert_eq!(bounds(cx, "panel-sheet").unwrap(), had);
    assert!(!workspace.read_with(cx, |workspace, _| workspace.is_panel_filled()));
}

#[gpui::test]
fn a_conversation_behind_the_filled_panel_says_it_has_a_reply_or_waits_on_you(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), "ses_dark");
    stand_in.set_facts("ses_dark", |facts| { facts.as_object_mut().unwrap().remove("asked"); });
    cx.simulate_keystrokes("secondary-alt-i");
    click(cx, "panel-fill");
    assert!(bounds(cx, "panel-fill-dot").is_none(), "nothing new, nothing said");

    let read_again = |cx: &mut VisualTestContext| {
        workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
        cx.run_until_parked();
    };
    stand_in.set_running("ses_dark", false);
    stand_in.unread("ses_dark", NOW);
    read_again(cx);
    assert!(bounds(cx, "session-unread-project-ses_dark").is_some(), "its row, though it's the one open");
    assert!(bounds(cx, "panel-fill-dot").is_some());
    assert!(stand_in.is_unread("ses_dark"), "covered, it isn't read: {:?}", stand_in.seen_at("POST", "kuvo/sessions/ses_dark/read").len());

    stand_in.set_facts("ses_dark", |facts| facts["asked"] = json!(NOW));
    read_again(cx);
    assert!(bounds(cx, "panel-fill-dot").is_some());
    assert!(bounds(cx, "session-unread-project-ses_dark").is_none(), "waiting on you comes before a reply");

    stand_in.set_facts("ses_dark", |facts| { facts.as_object_mut().unwrap().remove("asked"); });
    click(cx, "panel-fill");
    assert!(!stand_in.is_unread("ses_dark"), "in sight, it's read");
    read_again(cx);
    assert!(bounds(cx, "panel-fill-dot").is_none() && bounds(cx, "session-unread-project-ses_dark").is_none(), "in sight again");
}

/// The edge crosses the window once, a little at every frame and never back, and what's in the
/// panel is laid out once. With reduced motion it's there at once.
#[gpui::test]
fn the_panels_edge_crosses_the_window_once_and_its_tab_is_laid_out_once(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_signup", window, cx);
        workspace.toggle_panel(cx);
    });
    cx.run_until_parked();
    let had = bounds(cx, "side-panel").unwrap();
    let content = bounds(cx, "workspace-content").unwrap();
    let tiles = |cx: &mut VisualTestContext| bounds(cx, "new-tab").unwrap().size.width;
    let frames = |cx: &mut VisualTestContext| {
        let (mut widths, mut laid_out) = (Vec::new(), Vec::new());
        for _ in 0..24 {
            let Some(now) = bounds(cx, "panel-filled") else { break };
            widths.push(now.size.width);
            laid_out.push(tiles(cx));
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
        laid_out.dedup();
        (widths, laid_out)
    };

    click(cx, "panel-fill");
    let (widths, laid_out) = frames(cx);
    assert!(widths[0] <= had.size.width + px(1.), "from where it was: {widths:?}");
    assert!(widths.windows(2).all(|two| two[0] <= two[1]) && widths.iter().filter(|width| **width < px(1280.) - content.left()).count() > 5, "{widths:?}");
    assert_eq!(*widths.last().unwrap(), px(1280.) - content.left());
    assert_eq!(laid_out.len(), 1, "{laid_out:?}");

    click(cx, "panel-fill");
    let (widths, laid_out) = frames(cx);
    assert!(widths.len() > 5 && widths.windows(2).all(|two| two[0] >= two[1]), "{widths:?}");
    assert_eq!(laid_out.len(), 1, "{laid_out:?}");
    assert_eq!(bounds(cx, "side-panel").unwrap(), had);

    // Turned around halfway: from where it is, not from an end.
    click(cx, "panel-fill");
    for _ in 0..4 {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
    let halfway = bounds(cx, "panel-filled").unwrap().size.width;
    click(cx, "panel-fill");
    let turned = bounds(cx, "panel-filled").unwrap().size.width;
    assert!((turned - halfway).abs() < px(1.), "{halfway:?} then {turned:?}");
    frames(cx);

    cx.update(|_, cx| cx.set_reduce_motion(true));
    click(cx, "panel-fill");
    assert_eq!(bounds(cx, "panel-filled").unwrap().size.width, px(1280.) - content.left());
    click(cx, "panel-fill");
    assert_eq!(bounds(cx, "side-panel").unwrap(), had);
}
