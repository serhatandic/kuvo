//! One meaning for each mark, on every screen that has one: a green dot for what's at work, an amber
//! one for what waits on you, and blue only for something new. Read from what's painted, against the
//! stand-in box, in light and dark.

use gpui::{Bounds, Entity, Focusable, Hsla, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{ActiveTheme, Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn, appearance: Appearance) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(appearance, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&workspace.focus_handle(cx), cx);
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

/// What a dot can mean, by the theme's colour it's painted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Means {
    AtWork,
    WaitsOnYou,
    New,
}

/// What the dots painted inside `selector` mean: every small round in one of the three colours
/// (a shade darker or lighter on a hovered or selected row is the same hue).
fn dots(cx: &mut VisualTestContext, selector: &str) -> Vec<Means> {
    let within = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.update(|window, cx| {
        let c = &cx.theme().colors;
        let near = |one: Hsla, other: Hsla| (one.h - other.h).abs() < 0.02 && one.s > 0.2;
        let scale = window.scale_factor();
        // (A round is painted in strips, each with the whole round's bounds: once each.)
        let mut seen = Vec::new();
        window
            .painted_quads()
            .iter()
            .filter(|quad| {
                let (width, center) = (quad.bounds.size.width / scale, quad.bounds.center());
                let inside = within.scale(scale).contains(&center);
                inside && width.as_f32() <= 8. && quad.bounds.size.width == quad.bounds.size.height && quad.corner_radii.top_left.as_f32() > 0.
            })
            .filter(|quad| {
                let first = !seen.contains(&quad.bounds);
                if first {
                    seen.push(quad.bounds);
                }
                first
            })
            .filter_map(|quad| quad.background.as_solid())
            .filter_map(|color| match color {
                color if near(color, c.success) => Some(Means::AtWork),
                color if near(color, c.warning) => Some(Means::WaitsOnYou),
                color if near(color, c.accent) => Some(Means::New),
                _ => None,
            })
            .collect()
    })
}

const BOTH: [Appearance; 2] = [Appearance::Light, Appearance::Dark];

#[gpui::test]
fn the_sessions_list_marks_whats_at_work_green_and_what_waits_amber(cx: &mut TestAppContext) {
    for appearance in BOTH {
        let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW), appearance);
        assert_eq!(dots(cx, "session-project-ses_signup"), [Means::AtWork], "at work: green, and it doesn't turn");
        assert_eq!(dots(cx, "needs-ses_cms"), [Means::WaitsOnYou]);
        // Folded, a project says for its sessions what they'd say themselves.
        // (Its buttons take the dot's place while the pointer's on it.)
        click(cx, "project-Website");
        cx.simulate_mouse_move(gpui::point(px(1200.), px(900.)), None, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(dots(cx, "project-asking-Website"), [Means::WaitsOnYou]);
    }
}

#[gpui::test]
fn a_bots_page_and_its_row_use_the_same_dots_as_the_sessions(cx: &mut TestAppContext) {
    for appearance in BOTH {
        let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW), appearance);
        cx.dispatch_action(kuvo::area::ShowBots);
        click(cx, "bot-bot_mira");
        click(cx, "bot-chat-settings");
        assert_eq!(dots(cx, "work-working-ses_signup"), [Means::AtWork]);
        assert_eq!(dots(cx, "work-asking-ses_cms"), [Means::WaitsOnYou], "never blue, which means something new");
    }
}

#[gpui::test]
fn a_sessions_card_shows_its_dot_on_the_tile(cx: &mut TestAppContext) {
    for (field, value, means, words) in [
        ("asked", json!(NOW - 60_000.), Means::WaitsOnYou, "Waiting on you"),
        ("atWork", json!(true), Means::AtWork, "At work"),
    ] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.set_facts("ses_push", |facts| {
            facts[field] = value;
            if field == "atWork" {
                facts["running"] = json!(true);
            }
        });
        let (_, cx) = open(cx, stand_in, Appearance::Light);
        let row = bounds(cx, "session-project-ses_push").expect("its row");
        cx.simulate_mouse_move(row.center(), None, Modifiers::default());
        cx.run_until_parked();
        assert!(shown(cx, &format!("session-card-subtitle-This Mac · {words}")));
        assert_eq!(dots(cx, "session-card-tile"), [means], "{words}");
    }
}

#[gpui::test]
fn subagents_and_the_activity_button_say_at_work_and_waiting_on_you(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_background("ses_signup", json!({ "subagents": [
        { "session": "ses_sub", "since": NOW, "title": "Check the forms", "provider": "codex" },
        { "session": "ses_sub2", "since": NOW, "title": "Read the logs", "provider": "claude", "asking": true },
    ] }), &[]);
    let (workspace, cx) = open(cx, stand_in, Appearance::Light);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    assert_eq!(dots(cx, "conversation-activity-waiting"), [Means::WaitsOnYou], "what waits on you comes first");
    click(cx, "conversation-activity-button");
    click(cx, "activity-subagents");
    assert_eq!(dots(cx, "subagent-ses_sub"), [Means::AtWork]);
    assert_eq!(dots(cx, "subagent-ses_sub2"), [Means::WaitsOnYou]);
    assert!(shown(cx, "subagent-said-At work") && shown(cx, "subagent-said-Waiting on you"));
}

/// Activity's lines and rows, and the button that opens it, use the same dots.
#[gpui::test]
fn activity_marks_its_sessions_as_every_other_list_does(cx: &mut TestAppContext) {
    let session = |id: &str, state: &str| json!({ "session": id, "title": id, "state": state });
    for (appearance, asking) in [(Appearance::Light, true), (Appearance::Dark, true), (Appearance::Light, false), (Appearance::Dark, false)] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let mut sessions = vec![session("ses_limits", "working")];
        if asking {
            sessions.push(session("ses_cms", "asking"));
        }
        stand_in.set_background("ses_dark", json!({ "atWork": true, "activity": { "working": 1, "asking": sessions.len() - 1, "sessions": sessions } }), &[]);
        let (workspace, cx) = open(cx, stand_in, appearance);
        workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
        cx.run_until_parked();
        let (button, means) = if asking { ("waiting", Means::WaitsOnYou) } else { ("running", Means::AtWork) };
        assert_eq!(dots(cx, &format!("conversation-activity-{button}")), [means]);
        click(cx, "conversation-activity-button");
        assert_eq!(dots(cx, "activity-sessions"), [means]);
        if asking {
            assert_eq!(dots(cx, "activity-session-ses_cms"), [Means::WaitsOnYou]);
        }
    }
}

#[gpui::test]
fn the_work_queues_in_progress_is_grey_and_green_joins_only_while_someones_at_work(cx: &mut TestAppContext) {
    for appearance in BOTH {
        let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW), appearance);
        click(cx, "column-queue");
        assert_eq!(dots(cx, "item-wqi_231-status-in-progress"), [], "a status, not something going on now: grey");
        assert_eq!(dots(cx, "item-working-wqi_231"), [Means::AtWork]);
        let waiting: Vec<_> = ["wqi_230", "wqi_231", "wqi_232", "wqi_233", "wqi_234", "wqi_235", "wqi_236"]
            .into_iter()
            .map(|id| format!("item-{id}-status-needs-you"))
            .filter(|selector| bounds(cx, selector).is_some())
            .collect();
        assert!(!waiting.is_empty(), "the stand-in has one that needs you");
        for selector in waiting {
            assert_eq!(dots(cx, &selector), [Means::WaitsOnYou], "{selector}");
        }
    }
}

/// A question in a chat's news is "Waiting on you" only while its box says it waits: once it's
/// answered it's something that happened.
#[gpui::test]
fn a_question_in_the_news_has_the_amber_dot_only_while_it_waits(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "u_ask", "time": { "created": NOW - 60_000. }, "text": "[Session] …", "metadata": { "kuvo": {
        "note": { "from": "Its sessions", "line": "x" },
        "news": [{ "session": "ses_cms", "title": "CMS move", "status": "asks", "said": "Run the migration now?" }] } } }));
    let asking = json!({ "session": "ses_cms", "title": "CMS move", "state": "asking", "asking": { "messageID": "u_ask" } });
    stand_in.set_background("ses_dark", json!({ "activity": { "working": 0, "asking": 1, "sessions": [asking] } }), &[]);
    let (workspace, cx) = open(cx, stand_in.clone(), Appearance::Light);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
    cx.run_until_parked();
    let hear = |cx: &mut VisualTestContext| {
        let bars = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());
        bars.update(cx, |bars, cx| bars.read_at_once(cx));
        cx.run_until_parked();
    };
    hear(cx);
    assert_eq!(dots(cx, "letter-u_ask-0-line"), [Means::WaitsOnYou]);
    stand_in.set_background("ses_dark", json!({ "activity": { "working": 0, "asking": 0, "sessions": [] } }), &[]);
    hear(cx);
    assert_eq!(dots(cx, "letter-u_ask-0-line"), [], "answered: nothing waits");
}
