//! A bot's or session's own caps on its Activity card ("Pause At", #5768), as someone types them
//! against the stand-in box: any whole percentage, "65%" as typed, read and refused by the box in
//! its words; empty follows Settings, whose value the placeholder says; Follow Settings clears
//! both; a bot's are kept by its bot id; a box without caps shows none.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::settings::Caps;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

/// 2026-11-14, 09:53 UTC.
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
    cx.simulate_resize(size(px(1280.), px(1200.)));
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

/// What `window`'s field holds and says when empty, as the card has it.
fn field(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, window: &str) -> (String, String) {
    workspace.update_in(cx, |workspace, _, cx| {
        let bars = workspace.activity().expect("its Activity").read(cx).bars().expect("its Activity");
        let bars = bars.read(cx);
        let field = bars.caps().field(window).expect("a field for the window").read(cx);
        (field.text().to_owned(), field.placeholder_text().to_owned())
    })
}

/// Clears `window`'s field and types `text` into it, then Return.
fn type_cap(cx: &mut VisualTestContext, window: &str, text: &str) {
    click(cx, &format!("activity-cap-field-{window}"));
    cx.simulate_keystrokes("cmd-a backspace");
    if !text.is_empty() {
        cx.simulate_input(text);
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

#[gpui::test]
fn a_sessions_own_cap_is_typed_as_any_percentage_and_follows_settings_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_caps(Some(Caps::new((None, Some(80)))));
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "activity-caps"), "Pause At shows from a box with caps");
    // Empty: it follows Settings, which the placeholder says.
    assert_eq!(field(&workspace, cx, "session"), (String::new(), "Off · Settings".into()));
    assert_eq!(field(&workspace, cx, "weekly"), (String::new(), "80% · Settings".into()));
    assert!(!shown(cx, "activity-caps-follow"), "nothing of its own to follow Settings from");

    // "65%" as typed: the box reads it as 65, its own.
    type_cap(cx, "weekly", "65%");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, Some(65)));
    assert_eq!(field(&workspace, cx, "weekly").0, "65");
    assert!(shown(cx, "activity-caps-follow") && !shown(cx, "activity-caps-refused"));

    // Not a cap: the box's words, what was typed kept, nothing changed.
    type_cap(cx, "weekly", "6.5");
    assert!(shown(cx, "activity-caps-refused"), "the box's refusal is said");
    assert_eq!(field(&workspace, cx, "weekly").0, "6.5", "what was typed is kept to correct");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, Some(65)));

    // 100 and 0 (off) are caps; off for the 5 hours too.
    type_cap(cx, "weekly", "100");
    type_cap(cx, "session", "0");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (Some(0), Some(100)));
    assert_eq!(field(&workspace, cx, "session").0, "Off");
    assert!(!shown(cx, "activity-caps-refused"), "a change that takes clears the refusal");

    // Follow Settings: both follow again.
    click(cx, "activity-caps-follow");
    assert_eq!(stand_in.caps().unwrap().own("ses_signup"), (None, None));
    assert_eq!(field(&workspace, cx, "weekly"), (String::new(), "80% · Settings".into()));
    assert!(!shown(cx, "activity-caps-follow"));
}

#[gpui::test]
fn a_bots_caps_are_kept_by_its_bot_and_read_only_off_the_main_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_caps(Some(Caps::new((Some(90), None))));
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_area(kuvo::area::Area::Bots, window, cx);
        workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
        if workspace.activity().is_none() {
            workspace.toggle_activity(cx);
        }
    });
    cx.run_until_parked();
    assert_eq!(field(&workspace, cx, "session").1, "90% · Settings");
    type_cap(cx, "weekly", "65");
    let caps = stand_in.caps().unwrap();
    assert_eq!((caps.own("bot_mira"), caps.own("ses_mira")), ((None, Some(65)), (None, None)), "a bot's own, kept by its bot");
    assert!(stand_in.seen_at("PUT", "kuvo/agents/api/kuvo/usage/settings").iter().all(|seen| seen.path.ends_with("conversation=bot_mira")));

    // Off the main computer: shown as they are, not changed from here.
    let mut caps = stand_in.caps().unwrap();
    caps.why_not = Some("Change your setup’s usage settings on its main computer.".into());
    stand_in.set_caps(Some(caps));
    workspace.update_in(cx, |workspace, _, cx| {
        let bars = workspace.activity().unwrap().read(cx).bars().unwrap();
        bars.update(cx, |bars, cx| kuvo::plan_caps::read(bars, cx));
    });
    cx.run_until_parked();
    assert!(!shown(cx, "activity-caps-follow"), "nothing to follow Settings from here");
    let puts = stand_in.seen_at("PUT", "kuvo/agents/api/kuvo/usage/settings").len();
    type_cap(cx, "weekly", "50");
    assert_eq!(stand_in.seen_at("PUT", "kuvo/agents/api/kuvo/usage/settings").len(), puts, "nothing sent from a field that can't change");
    assert_eq!(field(&workspace, cx, "weekly").0, "65");
}

#[gpui::test]
fn a_box_without_caps_shows_none(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "conversation-activity-popover"));
    assert!(!shown(cx, "activity-caps"), "no Pause At where its box doesn't hold turns at caps");
    assert!(stand_in.seen_at("GET", "kuvo/agents/api/kuvo/usage/settings").is_empty(), "not even asked");
}
