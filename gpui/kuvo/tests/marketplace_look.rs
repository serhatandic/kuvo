//! What the Marketplace's field makes of any text: a skill, several, a service, a command, nothing
//! there. It answers under itself, against the stand-in box (nothing real is reached). Clicks and
//! keys go through the window as AppKit hands them on.

use std::time::Duration;

use gpui::{Bounds, Entity, ExternalPaths, FileDropEvent, Focusable, InputEvent as _, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::marketplace::Half;
use kuvo::stand_in::marketplace::{Sample, looks};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;
const LOOK: &str = "kuvo/marketplace/look";
const ADD: &str = "kuvo/marketplace/look/add";

fn open(cx: &mut TestAppContext) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.marketplace_sample(Sample::InUse);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1320.), px(1400.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    cx.dispatch_action(kuvo::area::ShowMarketplace);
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

/// Pastes the text of one of the stand-in's looks, as someone would who has it copied.
fn paste(cx: &mut VisualTestContext, look: &str) {
    let text = looks::typed(&format!("market-look-{look}")).expect("a look");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
    click(cx, "market-search");
    cx.simulate_keystrokes("secondary-a secondary-v");
    cx.run_until_parked();
}

fn bodies(stand_in: &StandIn, route: &str) -> Vec<Value> {
    stand_in.seen_at("POST", route).into_iter().filter_map(|seen| seen.body).collect()
}

fn names(body: &Value) -> Vec<&str> {
    body["skills"].as_array().into_iter().flatten().filter_map(|skill| skill["name"].as_str()).collect()
}

#[gpui::test]
fn a_pasted_link_to_a_skill_shows_it_in_full_and_return_adds_it(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx);
    paste(cx, "skill");
    assert!(shown(cx, "market-found-title") && shown(cx, "market-found-file") && shown(cx, "market-found-add"));
    assert!(!shown(cx, "market-tabs"), "in place of the halves, under the field");
    assert!(!shown(cx, "settings-sheet-content"), "nothing opens over the page");
    assert!(bodies(&stand_in, ADD).is_empty(), "nothing is added by looking");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = bodies(&stand_in, ADD);
    assert_eq!((sent.len(), names(&sent[0])), (1, vec!["quiet-ui"]));
    assert!(shown(cx, "market-found-added") && shown(cx, "market-found-done") && !shown(cx, "market-found-add"));
    // Yours has it, on.
    click(cx, "market-found-done-action");
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).half()), Half::Yours);
    assert!(shown(cx, "market-switch-quiet-ui"));
}

#[gpui::test]
fn one_you_have_opens_and_one_whose_name_is_taken_is_added_under_another(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    paste(cx, "have");
    assert!(shown(cx, "market-found-open") && !shown(cx, "market-found-add"));
    click(cx, "market-found-open");
    assert!(shown(cx, "market-skill-page"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    paste(cx, "clash");
    click(cx, "market-found-add");
    assert_eq!(bodies(&stand_in, ADD)[0]["skills"][0]["as"], json!("release-2"));
    click(cx, "market-found-done-action");
    assert!(shown(cx, "market-item-release") && shown(cx, "market-item-release-2"), "yours is as it was");
}

#[gpui::test]
fn a_repository_of_many_is_chosen_from_with_nothing_ticked(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    paste(cx, "list");
    assert!(shown(cx, "market-offer-0") && shown(cx, "market-filter") && shown(cx, "market-foot"));
    click(cx, "market-add-chosen");
    assert!(bodies(&stand_in, ADD).is_empty(), "nothing is ticked for you");
    // The filter narrows the list, and what's ticked stays ticked behind it.
    click(cx, "market-offer-0");
    click(cx, "market-filter");
    cx.simulate_input("dark");
    assert!(shown(cx, "market-offer-4") && !shown(cx, "market-offer-0"));
    click(cx, "market-offer-4");
    click(cx, "market-add-chosen");
    assert_eq!(names(&bodies(&stand_in, ADD)[0]), ["accessible-forms", "dark-mode"]);
    assert!(shown(cx, "market-show-yours"));
    click(cx, "market-show-yours");
    assert!(shown(cx, "market-switch-accessible-forms") && shown(cx, "market-switch-dark-mode"));
}

#[gpui::test]
fn one_of_many_is_read_first_and_back_keeps_what_was_ticked(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    paste(cx, "list");
    click(cx, "market-offer-0");
    click(cx, "market-read-5");
    assert!(shown(cx, "market-found-file") && shown(cx, "market-found-back") && !shown(cx, "market-offer-0"));
    assert!(bodies(&stand_in, LOOK).last().is_some_and(|body| body["skill"]["path"] == json!("empty-states")), "read then, not with the list");
    click(cx, "market-found-back");
    click(cx, "market-add-chosen");
    assert_eq!(names(&bodies(&stand_in, ADD)[0]), ["accessible-forms"]);
}

#[gpui::test]
fn what_couldnt_be_added_says_why_and_stays_ticked(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    stand_in.marketplace_look_fails_on(Some("dark-mode"));
    paste(cx, "list");
    click(cx, "market-offer-0");
    click(cx, "market-offer-4");
    click(cx, "market-add-chosen");
    assert_eq!(bodies(&stand_in, ADD).len(), 1);
    stand_in.marketplace_look_fails_on(None);
    click(cx, "market-add-chosen");
    assert_eq!(names(&bodies(&stand_in, ADD)[1]), ["dark-mode"], "only what's left is asked for again");
}

#[gpui::test]
fn a_page_says_how_it_led_to_the_skill(cx: &mut TestAppContext) {
    let (_, _, cx) = open(cx);
    paste(cx, "site");
    assert!(shown(cx, "market-trail") && shown(cx, "market-found-add"));
}

#[gpui::test]
fn one_too_large_says_so_and_offers_nothing_to_add(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    paste(cx, "refused");
    assert!(shown(cx, "market-found-refused") && !shown(cx, "market-found-add"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(bodies(&stand_in, ADD).is_empty());
}

#[gpui::test]
fn a_service_and_a_command_are_added_where_they_were_pasted(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    let added = |stand_in: &StandIn| bodies(stand_in, "kuvo/marketplace/apps/custom").into_iter().filter(|body| body["check"] == json!(false)).collect::<Vec<_>>();
    // One Kuvo knows is its own page, as from its row.
    paste(cx, "known");
    click(cx, "market-found-service");
    assert!(shown(cx, "market-app-page"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    // Another, and a command, are added right under the field: not typed again.
    paste(cx, "service");
    assert!(shown(cx, "market-add-form") && shown(cx, "market-api-key") && added(&stand_in).is_empty());
    click(cx, "market-add-submit");
    assert_eq!(added(&stand_in)[0]["input"], json!(looks::typed("market-look-service").unwrap()));
    paste(cx, "command");
    assert!(shown(cx, "market-found-runs") && shown(cx, "market-runs-on-here-key"), "what runs, and where, before anything runs");
    click(cx, "market-runs-on-mini-key");
    click(cx, "market-add-submit");
    let sent = added(&stand_in);
    assert_eq!((sent.len(), sent[1]["computer"].clone()), (2, json!("mini-key")));
    assert!(shown(cx, "market-found-added") && shown(cx, "market-found-try") && !shown(cx, "market-add-submit"));
}

#[gpui::test]
fn nothing_there_says_what_would_work_and_a_failure_can_be_tried_again(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    paste(cx, "nothing");
    assert!(shown(cx, "market-found-hint") && shown(cx, "market-found-page"));
    paste(cx, "failed");
    let asked = bodies(&stand_in, LOOK).len();
    click(cx, "market-found-retry");
    assert!(bodies(&stand_in, LOOK).len() > asked);
    // GitHub's limit has an end: the page says it, and looks again by itself.
    paste(cx, "wait");
    assert!(shown(cx, "market-found-wait") && !shown(cx, "market-found-retry"));
    let asked = bodies(&stand_in, LOOK).len();
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, LOOK).len(), asked + 1);
    assert!(shown(cx, "market-found-wait"), "still waiting, said the same way");
    // Escape: the page again, with nothing in the field, and the link first among the skills.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "market-tabs") && !shown(cx, "market-found"));
    assert!(shown(cx, "market-item-wait:waits") && shown(cx, "market-stop-wait:waits"));
    // Its row opens it where it was, and Stop lets go of it.
    click(cx, "market-item-wait:waits");
    assert!(shown(cx, "market-found-wait"));
    click(cx, "market-found-stop");
    assert!(shown(cx, "market-tabs") && !shown(cx, "market-item-wait:waits"));
    paste(cx, "wait");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "market-stop-wait:waits");
    assert!(!shown(cx, "market-item-wait:waits"));
    assert_eq!(bodies(&stand_in, "kuvo/marketplace/look/stop").len(), 2);
}

/// Other people's collections close Browse: pressing one looks at its link, and Clear leads back.
#[gpui::test]
fn a_collection_by_others_opens_as_its_link_would(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = open(cx);
    click(cx, "market-tab-browse");
    click(cx, "market-item-collection:northlight/skills");
    assert!(shown(cx, "market-found"));
    assert_eq!(bodies(&stand_in, LOOK).last().unwrap()["text"], "https://github.com/northlight/skills");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.marketplace().read(cx).half()), kuvo::marketplace::Half::Browse);
    assert!(shown(cx, "market-item-collection:northlight/skills"));
}

/// A link typed by hand is looked at from its text as it's typed, and followed only once typing
/// rests; what it led to goes as soon as the text is something else.
#[gpui::test]
fn a_typed_link_is_followed_once_typing_rests(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    click(cx, "market-search");
    for letter in looks::typed("market-look-skill").unwrap().chars() {
        cx.simulate_input(&letter.to_string());
    }
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    let followed = |stand_in: &StandIn| bodies(stand_in, LOOK).iter().filter(|body| body["first"] != json!(true)).count();
    assert_eq!(followed(&stand_in), 1, "not one for each letter");
    assert!(shown(cx, "market-found-add"));
    click(cx, "market-search");
    cx.simulate_keystrokes("end backspace");
    assert!(!shown(cx, "market-found-add"), "never one link's skill under another's text");
}

#[gpui::test]
fn a_folder_let_go_over_the_page_shows_whats_inside(cx: &mut TestAppContext) {
    let (stand_in, _, cx) = open(cx);
    let folder = looks::typed("market-look-folder").unwrap();
    let at = bounds(cx, "marketplace").expect("the page").center();
    cx.update(|window, cx| { window.dispatch_event(FileDropEvent::Entered { position: at, paths: ExternalPaths([folder.into()].into_iter().collect()) }.to_platform_input(), cx); });
    cx.run_until_parked();
    cx.update(|window, cx| { window.refresh(); window.draw(cx).clear(cx); });
    cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| { window.dispatch_event(FileDropEvent::Submit { position: at }.to_platform_input(), cx); });
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, LOOK).last().map(|body| body["text"].clone()), Some(json!(folder)));
    assert!(shown(cx, "market-offer-0") && shown(cx, "market-offer-1") && !shown(cx, "market-filter"), "two need no filter");
}
