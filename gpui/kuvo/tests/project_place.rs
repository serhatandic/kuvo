//! A session's project put on the computer it runs on (any of yours), against the stand-in box: what
//! its box says of it (`project` on the conversation's page) is drawn over the composer, a line
//! while it passes by itself and a card where there's something to decide or fix; each action is
//! one call to this computer's own box; nothing is said of a project that was never put anywhere.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::follow::ConversationUpdate;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_signup";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, Entity<ConversationView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(SESSION, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().cloned()).expect("the conversation");
    (workspace, view, cx)
}

/// Its box says `project` now, and the conversation is read again, as `project.updated` has it.
fn says(stand_in: &StandIn, view: &Entity<ConversationView>, project: Option<Value>, cx: &mut VisualTestContext) {
    stand_in.set_project(SESSION, project);
    let client = view.read_with(cx, |view, _| view.client().clone());
    let conversation = kuvo::conversation::read_now(&client, SESSION).expect("the conversation");
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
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

/// A card sits over the composer; a line, beside its controls under it.
fn over_composer(cx: &mut VisualTestContext, selector: &str) -> bool {
    let (Some(said), Some(field)) = (bounds(cx, selector), bounds(cx, "composer-field")) else { return false };
    said.bottom() <= field.top()
}

fn project(state: &str, shown: Value) -> Value {
    json!({ "placement": "plc_1", "computer": "key_studio", "from": "key_stand_in", "directory": "/home/kuvo/website", "state": state,
        "progress": null, "waiting": null, "error": null, "shown": shown, "env": { "found": [], "copied": false, "asked": false, "shown": null }, "changes": null, "bringBack": null })
}

#[gpui::test]
fn a_project_being_got_ready_says_so_in_a_line_with_a_spinner(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, view, cx) = open(cx, stand_in.clone());
    assert!(!shown(cx, "project-place"), "nothing for a project never put anywhere");
    says(&stand_in, &view, Some(project("copying", json!({ "tone": "working", "words": "Getting website ready on Studio… 45%", "short": "Getting website ready on Studio… 45%", "card": false }))), cx);
    assert!(shown(cx, "project-place") && shown(cx, "project-place-spinner"));
    assert!(!over_composer(cx, "project-place"), "a line, not a card");
    assert!(!shown(cx, "project-place-action"));
    // Waiting for the computer it's copied from: still a line, still under way.
    says(&stand_in, &view, Some(project("waiting", json!({ "tone": "working", "words": "Waiting for MacBook Pro: website is copied from it once it’s back", "short": "Waiting for MacBook Pro", "card": false }))), cx);
    assert!(shown(cx, "project-place-spinner") && !over_composer(cx, "project-place"));
    // Ready with nothing to say: gone.
    says(&stand_in, &view, Some(project("ready", Value::Null)), cx);
    assert!(!shown(cx, "project-place"));
}

#[gpui::test]
fn the_env_choice_is_a_card_unticked_and_ticking_it_asks_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, view, cx) = open(cx, stand_in.clone());
    let mut placed = project("copying", json!({ "tone": "working", "words": "Getting website ready on Studio… 45%", "short": "Getting website ready on Studio… 45%", "card": false }));
    placed["env"] = json!({ "found": [".env", ".env.local"], "asked": false, "copied": false,
        "shown": { "tone": "quiet", "words": "website has files Git doesn’t keep: .env and .env.local stay on MacBook Pro unless you copy them.", "short": "website has files Git doesn’t keep", "card": true, "action": { "id": "copy_env", "label": "Also copy .env files" } } });
    says(&stand_in, &view, Some(placed.clone()), cx);
    assert!(shown(cx, "project-env") && over_composer(cx, "project-env"), "a card over the composer");
    assert!(shown(cx, "project-place"), "with the line getting it ready");
    assert!(stand_in.project_calls().is_empty(), "nothing copied until it's ticked");
    click(cx, "project-env-copy");
    assert_eq!(stand_in.project_calls(), vec![json!({ "route": "kuvo/projects/placements/plc_1/action", "body": { "computer": "key_studio", "action": "copy_env", "copy": true } })]);
    // Asked: its box says no more of it.
    placed["env"] = json!({ "found": [".env", ".env.local"], "asked": true, "copied": false, "shown": null });
    says(&stand_in, &view, Some(placed), cx);
    assert!(!shown(cx, "project-env"));
}

#[gpui::test]
fn no_key_is_a_card_whose_add_ssh_key_opens_the_vault(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.show_vault();
    let (workspace, view, cx) = open(cx, stand_in.clone());
    says(&stand_in, &view, Some(project("waiting", json!({ "tone": "working", "words": "Waiting for MacBook Pro to copy website: Studio can’t get it from GitHub without an SSH key bots may use.", "short": "Waiting for MacBook Pro to copy website", "card": true, "action": { "id": "add_key", "label": "Add SSH Key…" } }))), cx);
    assert!(over_composer(cx, "project-place"), "a card over the composer");
    assert!(shown(cx, "project-place-spinner"), "still waiting, so under way");
    click(cx, "project-place-action");
    assert!(stand_in.project_calls().is_empty(), "no call: the Vault opens");
    let place = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).settings().map(|settings| settings.read(cx).place())));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert_eq!(place.as_deref(), Some("yours/vault"), "the Vault is open");
}

#[gpui::test]
fn a_failed_placement_is_a_card_whose_try_again_asks_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, view, cx) = open(cx, stand_in.clone());
    says(&stand_in, &view, Some(project("failed", json!({ "tone": "attention", "words": "Couldn’t get website ready on Studio: the copy from MacBook Pro stopped.", "short": "Couldn’t get website ready on Studio", "card": true, "action": { "id": "retry", "label": "Try Again" } }))), cx);
    assert!(over_composer(cx, "project-place") && !shown(cx, "project-place-spinner"));
    click(cx, "project-place-action");
    assert_eq!(stand_in.project_calls(), vec![json!({ "route": "kuvo/projects/placements/plc_1/action", "body": { "computer": "key_studio", "action": "retry" } })]);
}

#[gpui::test]
fn changes_on_the_other_computer_are_brought_back_from_a_line_which_then_names_the_branch(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, view, cx) = open(cx, stand_in.clone());
    let mut placed = project("ready", json!({ "tone": "quiet", "words": "Studio changed 3 files in website", "short": "Studio changed 3 files in website", "card": false, "action": { "id": "bring_back", "label": "Bring Changes to MacBook Pro" } }));
    placed["changes"] = json!({ "commits": 1, "files": 3 });
    says(&stand_in, &view, Some(placed.clone()), cx);
    assert!(shown(cx, "project-place") && !over_composer(cx, "project-place") && !shown(cx, "project-place-spinner"));
    click(cx, "project-place-action");
    assert_eq!(stand_in.project_calls(), vec![json!({ "route": "kuvo/projects/bring-back", "body": { "from": "key_studio", "directory": "/home/kuvo/website" } })]);
    // Under way, then done: its own line, and the offer gone (its box drops it).
    placed["shown"] = Value::Null;
    placed["bringBack"] = json!({ "id": "bb_1", "state": "applying", "branch": null, "commits": 1, "files": 3, "error": null, "shown": { "tone": "working", "words": "Bringing the changes to MacBook Pro…", "short": "Bringing the changes to MacBook Pro…", "card": false } });
    says(&stand_in, &view, Some(placed.clone()), cx);
    assert!(shown(cx, "project-bring-back") && shown(cx, "project-bring-back-spinner"));
    placed["bringBack"] = json!({ "id": "bb_1", "state": "done", "branch": "kuvo/website-dec-14", "commits": 1, "files": 3, "error": null, "shown": { "tone": "done", "words": "Brought to MacBook Pro: on the new branch kuvo/website-dec-14", "short": "Brought to MacBook Pro", "card": false } });
    says(&stand_in, &view, Some(placed), cx);
    assert!(shown(cx, "project-bring-back") && !shown(cx, "project-bring-back-spinner") && !over_composer(cx, "project-bring-back"));
    assert!(!shown(cx, "project-place"));
}
