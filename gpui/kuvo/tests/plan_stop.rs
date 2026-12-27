//! What a stopped conversation offers to go on.
use gpui::{TestAppContext, VisualTestContext};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> &mut VisualTestContext {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    cx
}

#[gpui::test]
fn a_refused_plan_opens_its_account_and_can_select_another_agent(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message("ses_dark", json!({
        "type":"idle", "id":"plan", "time":{"created":NOW}, "outcome":"failed", "line":"Refused", "tone":"danger",
        "metadata":{"kuvo":{"stop":{"kind":"provider.billing","actions":[
            {"id":"signInAgain","account":"claude-code","side":"agents","label":"Again","name":"Claude Code"},
            {"id":"useModel","label":"Switch","model":{"providerID":"codex-cli","id":"default"}}
        ]}}}
    }));
    let cx = open(cx, stand_in.clone());
    let mut click = |selector| {
        let bounds = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
        cx.run_until_parked();
    };
    click("continue-plan-1");
    assert_eq!(stand_in.model_of("ses_dark")["providerID"], "codex-cli");
    // (Accounts is read on a worker thread.)
    cx.executor().allow_parking();
    let again = cx.debug_bounds("continue-plan-0").unwrap();
    cx.simulate_click(again.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-title").is_some(), "Accounts");
}

/// Where the sign-in is what's missing, the bar at the message box asks for it: once.
#[gpui::test]
fn a_sign_in_that_ended_is_asked_for_by_the_bar_alone(cx: &mut TestAppContext) {
    use kuvo::stand_in::sign_in_waits::{Agent, CLAUDE};
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| settings.agents_stand(&["codex-cli"], &["claude-code"]));
    stand_in.waits_for("ses_dark", Agent { ended: true, ..CLAUDE });
    stand_in.add_message("ses_dark", json!({
        "type":"idle", "id":"plan", "time":{"created":NOW}, "outcome":"failed", "line":"Claude Code is signed out.", "tone":"danger",
        "metadata":{"kuvo":{"stop":{"kind":"signin","actions":[
            {"id":"signInAgain","account":"claude-code","side":"agents","label":"Sign In Again","name":"Claude Code"},
            {"id":"useModel","label":"Use Codex","model":{"providerID":"codex-cli","id":"default"}}
        ]}}}
    }));
    let cx = open(cx, stand_in.clone());
    assert!(cx.debug_bounds("sign-in-bar").is_some());
    assert!(cx.debug_bounds("continue-plan-0").is_none() && cx.debug_bounds("continue-plan-1").is_some());
}

/// A turn that failed on an early version goes back from under its error, once.
#[gpui::test]
fn a_turn_that_failed_on_an_early_version_offers_the_way_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_agent_metadata("codex-cli", json!({ "earlyVersions": true, "early": true, "goBack": "1.2.2" }));
    stand_in.add_message("ses_dark", json!({
        "type":"idle", "id":"early", "time":{"created":NOW}, "outcome":"failed", "line":"It broke", "tone":"danger",
        "metadata":{"kuvo":{"stop":{"kind":"early","detail":"An early version","actions":[
            {"id":"goBack","account":"codex-cli","label":"Go Back to 1.2.2"}
        ]}}}
    }));
    let cx = open(cx, stand_in.clone());
    let button = cx.debug_bounds("continue-early-0").expect("the way back");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let asked = stand_in.seen_at("POST", "kuvo/agents/early-versions");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].body, Some(json!({ "provider": "codex-cli", "do": "back" })));
    assert!(cx.debug_bounds("continue-early-0").is_none(), "it's on its way");
}
