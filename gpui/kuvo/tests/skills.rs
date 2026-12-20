//! Writing a skill on a page of its own (#5476), against the stand-in box: New Skill opens the
//! page beside the Marketplace's list, in the box's words; what's typed is kept by the box as it's
//! typed and saved with Create Skill; an agent drafts it on the page, step by step, and it can be
//! asked for a change or undone; the name is checked; files are added and written; Cancel lets
//! the draft go; Edit opens a skill of yours there; and a box without the page keeps its form.
//! Clicks and keys go through the window as AppKit hands them on.

use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::marketplace::SkillEditorView;
use kuvo::stand_in::marketplace::{DRAFT_NAME, DRAFT_WHEN, Sample};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;

fn open<'a>(cx: &'a mut TestAppContext, lacks: &[&str]) -> (StandIn, Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(lacks);
    stand_in.marketplace_sample(Sample::InUse);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1320.), px(1600.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (stand_in, workspace, cx)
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

fn type_into(cx: &mut VisualTestContext, selector: &str, words: &str) {
    click(cx, selector);
    cx.simulate_input(words);
    cx.run_until_parked();
}

/// Typing rests, so what's typed is sent (and the name checked).
fn rest(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(700));
    cx.run_until_parked();
}

fn sent(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("POST", "kuvo/marketplace/skill-editor").into_iter().filter_map(|seen| seen.body).collect()
}

fn actions(stand_in: &StandIn) -> Vec<String> {
    sent(stand_in).iter().map(|body| body["action"].as_str().unwrap_or_default().to_owned()).collect()
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Option<String>, Option<String>) {
    workspace.read_with(cx, |workspace, cx| {
        let (title, beside) = workspace.title(cx);
        (title.map(|title| title.to_string()), beside.map(|beside| beside.to_string()))
    })
}

fn editor(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<SkillEditorView>> {
    workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).skill_editor().cloned())
}

fn written(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, String, String) {
    let editor = editor(workspace, cx).expect("the skill's page");
    editor.read_with(cx, |editor, cx| {
        let fields = editor.written(cx);
        (fields.name, fields.description, fields.instructions)
    })
}

fn new_skill(cx: &mut VisualTestContext) {
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    click(cx, "market-action-create");
}

#[gpui::test]
fn the_skill_editor_opens_the_shared_picker_at_large_text(cx: &mut TestAppContext) {
    let (_, _, cx) = open(cx, &[]);
    cx.update(|_, cx| kuvo_ui::TextSize::set(kuvo_ui::TextSize::Large, cx));
    new_skill(cx);
    click(cx, "skill-editor-model");
    let rail = bounds(cx, "model-rail-divider").expect("Favourites");
    let search = bounds(cx, "model-picker-search-divider").expect("Search");
    assert_eq!(rail.bottom(), search.bottom());
}

#[gpui::test]
fn new_skill_opens_its_page_beside_the_marketplaces_list_in_the_boxs_words(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    new_skill(cx);
    assert!(shown(cx, "skill-editor"), "a page of its own, not a sheet");
    assert!(!shown(cx, "settings-sheet-content"));
    // The Marketplace's list stays beside it.
    assert!(shown(cx, "market-section-skills") && shown(cx, "market-section-agents"));
    assert_eq!(title(&workspace, cx), (Some("New Skill".into()), Some("Skills".into())));
    assert_eq!(stand_in.seen_at("GET", "kuvo/marketplace/skill-editor").len(), 1);
    // Nothing written: the agent's invitation fills the editor, and Create Skill waits.
    assert!(shown(cx, "skill-editor-invite") && shown(cx, "skill-editor-model"));
    assert!(!shown(cx, "skill-editor-instructions"));
    click(cx, "skill-editor-save");
    assert!(sent(&stand_in).is_empty(), "nothing to create yet");
    // Back to the list: nothing's held, and the page is gone.
    click(cx, "skill-editor-back");
    assert!(!shown(cx, "skill-editor") && shown(cx, "market-chip-your-skills"));
}

#[gpui::test]
fn what_you_write_is_kept_as_its_typed_and_created_for_every_computer(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    new_skill(cx);
    click(cx, "skill-editor-write-yourself");
    assert!(shown(cx, "skill-editor-instructions") && !shown(cx, "skill-editor-invite"));
    cx.simulate_input("# Deploy notes\n\nList what shipped.");
    type_into(cx, "skill-editor-name", "deploy-notes");
    type_into(cx, "skill-editor-description", "Writing notes for a deploy");
    assert!(sent(&stand_in).is_empty(), "sent once typing rests");
    rest(cx);
    let kept = sent(&stand_in);
    assert_eq!(kept.len(), 1, "one change for what was typed together: {kept:?}");
    assert_eq!(kept[0]["action"], json!("update"));
    assert_eq!((kept[0]["name"].clone(), kept[0]["description"].clone(), kept[0]["instructions"].clone()), (json!("deploy-notes"), json!("Writing notes for a deploy"), json!("# Deploy notes\n\nList what shipped.")));
    assert_eq!(kept[0]["version"], json!("new"), "made to the version the box said");
    assert_eq!(title(&workspace, cx), (Some("deploy-notes".into()), Some("Skills".into())));
    // The name's free: no warning under it.
    assert!(!stand_in.seen_at("GET", "kuvo/marketplace/skill-name").is_empty());
    assert!(!shown(cx, "skill-editor-name-problem"));
    // Preview draws the Markdown.
    click(cx, "markdown-preview");
    assert!(shown(cx, "skill-editor-rendered") && !shown(cx, "skill-editor-instructions"));
    click(cx, "markdown-write");
    click(cx, "skill-editor-save");
    let saved = sent(&stand_in).pop().unwrap();
    assert_eq!(saved["action"], json!("save"));
    assert_eq!(saved["name"], json!("deploy-notes"));
    assert_ne!(saved["version"], json!("new"), "made to the version the update came back with");
    // Back on the list, with it there.
    assert!(!shown(cx, "skill-editor"));
    assert!(shown(cx, "market-item-deploy-notes"));
}

#[gpui::test]
fn an_agent_drafts_it_on_the_page_and_its_draft_can_be_undone(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    new_skill(cx);
    click(cx, "skill-editor-draft");
    assert!(sent(&stand_in).is_empty(), "nothing described yet");
    type_into(cx, "skill-editor-request", "Cut a release and stop before publishing.");
    click(cx, "skill-editor-draft");
    let asked = sent(&stand_in).pop().unwrap();
    assert_eq!(asked["action"], json!("draft"));
    assert_eq!(asked["request"], json!("Cut a release and stop before publishing."));
    assert!(asked["model"]["providerID"].is_string() && asked["model"]["id"].is_string(), "with this computer's model: {asked}");
    // Drafting: the box's words over the editor, and nothing to save meanwhile.
    assert!(shown(cx, "skill-editor-strip") && shown(cx, "skill-editor-stop"));
    // It writes a step; the page shows it as it's written.
    assert!(stand_in.marketplace_skill_draft_step());
    rest(cx);
    let (name, description, instructions) = written(&workspace, cx);
    assert_eq!((name.as_str(), description.as_str()), (DRAFT_NAME, DRAFT_WHEN));
    assert!(instructions.starts_with("# Release checklist") && !instructions.contains("## Done when"));
    assert!(shown(cx, "skill-editor-file-scripts/check-version.sh"), "its file beside it");
    assert!(stand_in.marketplace_skill_draft_step());
    rest(cx);
    assert!(written(&workspace, cx).2.contains("## Done when"));
    assert!(shown(cx, "skill-editor-undo") && shown(cx, "skill-editor-ask") && !shown(cx, "skill-editor-stop"));
    // A change asked for is drafted from what's there.
    type_into(cx, "skill-editor-ask", "add a step for the website");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let change = sent(&stand_in).pop().unwrap();
    assert_eq!((change["action"].clone(), change["request"].clone()), (json!("draft"), json!("add a step for the website")));
    assert!(change["instructions"].as_str().unwrap().contains("## Done when"));
    // Stopped, then undone: back to nothing written.
    click(cx, "skill-editor-stop");
    assert_eq!(actions(&stand_in).last().map(String::as_str), Some("stop"));
    click(cx, "skill-editor-undo");
    assert_eq!(actions(&stand_in).last().map(String::as_str), Some("undo"));
    let (name, _, instructions) = written(&workspace, cx);
    assert!(instructions.contains("## Done when") && name == DRAFT_NAME, "back to what was there before the change was asked for");
}

#[gpui::test]
fn a_name_another_skill_has_says_where_it_is(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, &[]);
    new_skill(cx);
    click(cx, "skill-editor-write-yourself");
    type_into(cx, "skill-editor-name", "release");
    rest(cx);
    let asked = stand_in.seen_at("GET", "kuvo/marketplace/skill-name");
    assert!(asked.iter().any(|seen| seen.path.contains("name=release")), "{asked:?}");
    assert!(shown(cx, "skill-editor-name-problem"));
    type_into(cx, "skill-editor-name", "-notes");
    rest(cx);
    assert!(!shown(cx, "skill-editor-name-problem"));
}

#[gpui::test]
fn files_are_added_beside_the_instructions_and_written_there(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    new_skill(cx);
    click(cx, "skill-editor-add-file");
    click(cx, "menu-item-New text file");
    assert!(shown(cx, "skill-editor-name-sheet"));
    cx.simulate_input("scripts/notes.sh");
    click(cx, "skill-editor-name-go");
    let added = sent(&stand_in).pop().unwrap();
    assert_eq!((added["action"].clone(), added["path"].clone()), (json!("add-file"), json!("scripts/notes.sh")));
    // Shown in its folder, picked, and written in.
    assert!(shown(cx, "skill-editor-folder-scripts") && shown(cx, "skill-editor-file-path"));
    type_into(cx, "skill-editor-file-text", "echo hi");
    rest(cx);
    let edited = sent(&stand_in).pop().unwrap();
    assert_eq!((edited["action"].clone(), edited["path"].clone(), edited["text"].clone()), (json!("edit-file"), json!("scripts/notes.sh"), json!("echo hi")));
    // SKILL.md again, then back: its text is the box's.
    click(cx, "skill-editor-file-SKILL.md");
    click(cx, "skill-editor-file-scripts/notes.sh");
    let shown_file = editor(&workspace, cx).unwrap().read_with(cx, |editor, cx| editor.shown_file(cx));
    assert_eq!(shown_file, ("scripts/notes.sh".into(), "echo hi".into()));
}

#[gpui::test]
fn cancel_lets_the_draft_go_and_back_keeps_it(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    new_skill(cx);
    click(cx, "skill-editor-write-yourself");
    type_into(cx, "skill-editor-name", "held-notes");
    rest(cx);
    // Back: held by the box, and there again as it's opened.
    click(cx, "skill-editor-back");
    assert!(!shown(cx, "skill-editor"));
    click(cx, "market-action-create");
    assert_eq!(written(&workspace, cx).0, "held-notes");
    assert!(!shown(cx, "skill-editor-invite"), "what's written, not the invitation");
    click(cx, "skill-editor-cancel");
    assert_eq!(actions(&stand_in).last().map(String::as_str), Some("discard"));
    assert!(!shown(cx, "skill-editor"));
    click(cx, "market-action-create");
    assert_eq!(written(&workspace, cx).0, "");
}

#[gpui::test]
fn edit_opens_a_skill_of_yours_on_its_page(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    click(cx, "market-item-release");
    click(cx, "market-skill-edit");
    assert!(shown(cx, "skill-editor") && !shown(cx, "market-skill-sheet"));
    assert!(stand_in.seen_at("GET", "kuvo/marketplace/skill-editor").iter().any(|seen| seen.path.contains("skill=release")));
    assert_eq!(title(&workspace, cx), (Some("release".into()), Some("Skills".into())));
    let (name, description, instructions) = written(&workspace, cx);
    assert_eq!((name.as_str(), description.as_str()), ("release", "Write release notes from the commits since the last tag."));
    assert!(instructions.starts_with("List the commits since the last tag"));
    // Its own: no invitation, and Revert only once it's changed.
    assert!(!shown(cx, "skill-editor-invite") && !shown(cx, "skill-editor-revert"));
    type_into(cx, "skill-editor-instructions", " Keep it short.");
    rest(cx);
    let kept = sent(&stand_in).pop().unwrap();
    assert_eq!((kept["action"].clone(), kept["skill"].clone()), (json!("update"), json!("release")));
    assert!(shown(cx, "skill-editor-revert"));
    click(cx, "skill-editor-revert");
    assert_eq!(actions(&stand_in).last().map(String::as_str), Some("discard"));
    assert!(!written(&workspace, cx).2.contains("Keep it short."), "back to what's saved");
}

#[gpui::test]
fn a_box_without_the_page_keeps_its_new_skill_form(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, &[kuvo_box::marketplace::SKILL_EDITOR]);
    new_skill(cx);
    assert!(!shown(cx, "skill-editor"));
    assert!(shown(cx, "settings-sheet-content"), "the box's form");
    assert!(stand_in.seen_at("GET", "kuvo/marketplace/skill-editor").is_empty());
}

#[gpui::test]
fn back_straight_after_typing_keeps_what_was_typed(cx: &mut TestAppContext) {
    let (_, workspace, cx) = open(cx, &[]);
    new_skill(cx);
    click(cx, "skill-editor-write-yourself");
    type_into(cx, "skill-editor-name", "quick-notes");
    // Back before typing rests: what's typed is still sent.
    click(cx, "skill-editor-back");
    assert!(!shown(cx, "skill-editor"));
    click(cx, "market-action-create");
    assert_eq!(written(&workspace, cx).0, "quick-notes");
}

#[gpui::test]
fn a_skill_conflict_on_an_older_computer_keeps_the_draft_and_refreshes_the_revision(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, &[kuvo_box::marketplace::SKILL_EDITOR]);
    click(cx, "rail-marketplace");
    click(cx, "market-section-skills");
    click(cx, "market-item-release");
    click(cx, "market-skill-edit");
    type_into(cx, "market-field-instructions", "draft");
    let other = BoxClient::new(stand_in.clone());
    other.edit_skill("release", "new description", "remote", Some("rev-release")).unwrap();
    click(cx, "market-sheet-submit");
    assert!(shown(cx, "market-form-sheet"));
    let requests = || stand_in.seen_at("PATCH", "kuvo/marketplace/skills/release");
    assert_eq!(requests().len(), 2);
    click(cx, "market-sheet-submit");
    assert!(!shown(cx, "market-form-sheet"));
    let sent = requests().into_iter().filter_map(|seen| seen.body).collect::<Vec<_>>();
    assert_eq!(sent.len(), 3);
    assert_ne!(sent[2]["was"], sent[1]["was"]);
    assert_eq!(sent[2]["description"], "new description");
    assert_eq!(sent[2]["instructions"], sent[1]["instructions"]);
    assert!(sent[2]["instructions"].as_str().unwrap().contains("draft"));
}
