//! New Skill and Change… go through a chat, against the stand-in box: New Skill opens a new session
//! with the request begun and the cursor after it; Change… opens a chat with the skill as it is on
//! its card, to fix by hand or to finish the sentence. Nothing is sent before the person does.
//! A box without it offers neither.

use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::marketplace::Sample;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::models::StartIn;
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
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&workspace.focus_handle(cx), cx);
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

fn begun(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("POST", "kuvo/marketplace/skill-chat").into_iter().filter_map(|seen| seen.body).collect()
}

/// The open conversation, and what's typed in its message box.
fn chat(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, String) {
    workspace.read_with(cx, |workspace, cx| {
        let conversation = workspace.conversation().expect("a conversation").read(cx);
        (conversation.session().to_owned(), conversation.composer().read(cx).field().read(cx).text().to_owned())
    })
}

#[gpui::test]
fn new_skill_opens_a_new_session_with_the_request_begun(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    cx.dispatch_action(kuvo::area::ShowMarketplace);
    click(cx, "market-add");
    click(cx, "menu-item-New Skill");
    assert_eq!(begun(&stand_in), vec![json!({})]);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Sessions);
    cx.simulate_input("release notes");
    let typed = workspace.read_with(cx, |workspace, cx| workspace.landing().read(cx).field().read(cx).text().to_owned());
    assert_eq!(typed, "Write a skill for release notes", "the cursor is after what's begun");
    assert!(stand_in.seen_at("POST", "kuvo/sessions").is_empty(), "nothing starts before it's sent");
}

/// A skill is for all your work: it starts in no project, and one can still be picked for it. New
/// sessions after it start where they did.
#[gpui::test]
fn a_new_skill_starts_in_no_project_and_leaves_the_one_picked_for_new_sessions(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    let place = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, _| workspace.landing_place());
    let skill = |cx: &mut VisualTestContext| {
        cx.dispatch_action(kuvo::area::ShowMarketplace);
        click(cx, "market-add");
        click(cx, "menu-item-New Skill");
    };
    cx.dispatch_action(kuvo::NewSession);
    cx.run_until_parked();
    let projects = workspace.read_with(cx, |workspace, _| workspace.landing_projects(None));
    let (picked, other) = (StartIn::Project(projects[1].0.clone()), StartIn::Project(projects[2].0.clone()));
    workspace.update_in(cx, |workspace, _, cx| workspace.pick_place(picked.clone(), cx));

    skill(cx);
    assert_eq!(place(cx), StartIn::Chat);
    // Back to what's begun, it still starts there.
    cx.dispatch_action(kuvo::area::ShowMarketplace);
    cx.simulate_keystrokes("secondary-[");
    cx.run_until_parked();
    assert_eq!(place(cx), StartIn::Chat);
    cx.simulate_input("release notes");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let started = stand_in.seen_at("POST", "kuvo/sessions").into_iter().filter_map(|seen| seen.body).collect::<Vec<_>>();
    assert!(started.len() == 1 && started[0]["chat"] == true && started[0].get("project").is_none(), "{started:?}");
    cx.dispatch_action(kuvo::NewSession);
    cx.run_until_parked();
    assert_eq!(place(cx), picked, "an ordinary one starts where it did");

    // A project picked for the skill is that one's alone.
    skill(cx);
    workspace.update_in(cx, |workspace, _, cx| workspace.pick_place(other.clone(), cx));
    assert_eq!(place(cx), other);
    cx.simulate_keystrokes("secondary-a backspace");
    cx.dispatch_action(kuvo::NewSession);
    cx.run_until_parked();
    assert_eq!(place(cx), picked);
}

#[gpui::test]
fn change_opens_a_chat_with_the_skill_on_its_card(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    cx.dispatch_action(kuvo::area::ShowMarketplace);
    click(cx, "market-item-release");
    click(cx, "market-page-change");
    assert_eq!(begun(&stand_in), vec![json!({ "skill": "release" })]);
    let (session, typed) = chat(&workspace, cx);
    assert_eq!(typed, "Change the skill release so that ");
    assert!(shown(cx, "proposal-instructions"), "the skill as it is, to fix by hand");
    cx.simulate_input("it asks first");
    assert_eq!(chat(&workspace, cx).1, "Change the skill release so that it asks first");
    assert!(stand_in.seen_at("POST", &format!("kuvo/sessions/{session}/messages")).is_empty(), "nothing is sent");
    // Back goes to the skill it was asked from.
    cx.simulate_keystrokes("secondary-[");
    cx.run_until_parked();
    assert!(shown(cx, "market-page-change"));
}

#[gpui::test]
fn someone_elses_skill_is_changed_from_more(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    cx.dispatch_action(kuvo::area::ShowMarketplace);
    click(cx, "market-item-pr-checklist");
    assert!(!shown(cx, "market-page-change"));
    click(cx, "market-page-more");
    click(cx, "menu-item-Change…");
    assert_eq!(begun(&stand_in), vec![json!({ "skill": "pr-checklist" })]);
    assert_eq!(chat(&workspace, cx).1, "Change the skill pr-checklist so that ");
    // (Its list hasn't said yet what it's called.)
    let title = workspace.read_with(cx, |workspace, cx| workspace.title(cx).0);
    assert_eq!(title.as_deref(), Some("Change PR checklist"));
    assert!(shown(cx, "proposal-instructions"));
}

/// The skill went away on another computer: its page stays and says so, and no chat opens.
#[gpui::test]
fn a_chat_that_cant_begin_says_why_where_it_was_asked_for(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx, &[]);
    cx.dispatch_action(kuvo::area::ShowMarketplace);
    click(cx, "market-item-release");
    BoxClient::new(stand_in.clone()).remove_skill("release", None).unwrap();
    click(cx, "market-page-change");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Marketplace);
    assert!(shown(cx, "market-page-problem") && shown(cx, "market-page-change"));
}

#[gpui::test]
fn a_box_without_the_chat_offers_neither(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx, &[kuvo_box::marketplace::SKILL_CHAT]);
    cx.dispatch_action(kuvo::area::ShowMarketplace);
    click(cx, "market-add");
    assert!(shown(cx, "menu-item-Folder or ZIP…") && !shown(cx, "menu-item-New Skill"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "market-item-release");
    assert!(!shown(cx, "market-page-change"));
    click(cx, "market-page-more");
    assert!(!shown(cx, "menu-item-Change…"));
    assert!(begun(&stand_in).is_empty());
}
