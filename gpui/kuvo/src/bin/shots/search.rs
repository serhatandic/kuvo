//! The one search for everything, in each state it can be in: `search-<state>`, light and dark.

use gpui::{AppContext as _, HeadlessAppContext, Window, px, size};
use kuvo::Workspace;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;
use std::time::Duration;

/// A state, its window, and what's typed in it.
type Shot = (&'static str, (f32, f32), &'static str);

const SIZE: (f32, f32) = (1100., 720.);
const DAY: f64 = 86_400_000.;

const SHOTS: &[Shot] = &[
    ("nothing-typed", SIZE, ""),
    ("typing", SIZE, "launch"),
    ("number", SIZE, "#232"),
    ("place", SIZE, "set"),
    ("looking", SIZE, "launch"),
    ("away", SIZE, "launch"),
    ("reading", SIZE, "launch"),
    ("nothing-found", SIZE, "zebra"),
    ("nothing-found-reading", SIZE, "zebra"),
    ("nothing-found-away", SIZE, "zebra"),
    ("first-day", SIZE, ""),
    ("long-names", SIZE, "invitation"),
    ("hundreds", SIZE, "flood"),
    ("hundreds-opened", SIZE, "flood"),
    ("gone", SIZE, "launch"),
    ("loading", SIZE, "launch"),
    ("not-searched", SIZE, "launch"),
    ("narrow", (640., 480.), "launch"),
    ("group-chat", SIZE, "offline"),
    ("group-chat-waits", SIZE, ""),
];

fn stands(state: &str) -> StandIn {
    if state == "first-day" {
        return StandIn::empty(Replies::Never);
    }
    let mac = StandIn::at(Replies::Never, super::NOW);
    mac.set_facts("ses_signup", |facts| facts["title"] = json!("Launch the new sign-up form"));
    mac.set_facts("ses_dark", |facts| (facts["title"], facts["archived"], facts["updated"]) = (json!("Launch checklist for the API"), json!(true), json!(super::NOW - 24. * DAY)));
    mac.rename_bot("bot_release", "Launch Captain");
    mac.add_bots_session("ses_theirs", "Launch notes for the beta", "bot_mira", Some("website"), super::NOW - DAY, "Start from the changelog.");
    mac.add_bots_session("ses_said", "Tests that fail by themselves", "bot_mira", Some("website"), super::NOW - 2. * DAY, "The browser tests start before the launch of the server, so they fail by themselves.");
    match state {
        "away" | "nothing-found-away" => mac.set_search_away(&["hetzner"]),
        "reading" | "nothing-found-reading" => mac.set_search_incomplete(&["hetzner"]),
        "not-searched" => mac.set_search_fails(true),
        "group-chat" => mac.live_group_chat(),
        "group-chat-waits" => mac.rested_group_chat(0),
        "long-names" => {
            let long = "Fix the sign-up form wiping on a taken email when the previous invitation has expired and nobody was told";
            mac.set_facts("ses_signup", |facts| facts["title"] = json!(long));
            mac.rename_bot("bot_inbox", "The invitation keeper that also answers everything else in the inbox");
            mac.add_bots_session("ses_long", &format!("{long} again"), "bot_inbox", Some("a-project-with-quite-a-long-name"), super::NOW, "");
        }
        "hundreds" | "hundreds-opened" => {
            for n in 0..412 {
                mac.add_bots_session(&format!("ses_flood{n}"), &format!("Flood test {}", n + 1), "bot_mira", Some("website"), super::NOW - n as f64, "");
            }
        }
        _ => {}
    }
    mac
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for (state, (width, height), typed) in SHOTS {
        let slug = format!("search-{state}");
        if !only.is_empty() && !only.contains(&slug) {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let mac = stands(state);
            let client = BoxClient::new(mac.clone());
            let window = cx.open_window(size(px(*width), px(*height)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
            let with = |cx: &mut HeadlessAppContext, does: &mut dyn FnMut(&mut Workspace, &mut Window, &mut gpui::Context<Workspace>)| -> anyhow::Result<()> {
                cx.update_window(window.into(), |root, window, cx| root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| does(workspace, window, cx)))?;
                cx.run_until_parked();
                Ok(())
            };
            with(cx, &mut |workspace, window, cx| {
                workspace.set_now(super::NOW, cx);
                if *state == "loading" {
                    workspace.skip_first_run(cx);
                    return;
                }
                workspace.read_at_once(cx);
                workspace.read_bots_at_once(cx);
                if *state == "nothing-typed" {
                    for session in ["ses_mira", "ses_recipes", "ses_dark", "ses_lighthouse"] {
                        workspace.open_session_now(session, window, cx);
                    }
                }
            })?;
            with(cx, &mut |workspace, window, cx| {
                if *state == "looking" {
                    workspace.hold_search();
                }
                let field = workspace.open_quick_search(window, cx).expect("the search");
                field.update(cx, |field, cx| field.set_text(*typed, cx));
            })?;
            match *state {
                "looking" => with(cx, &mut |workspace, window, cx| workspace.answer_search(false, window, cx))?,
                "hundreds-opened" => {
                    for key in ["up", "enter"] {
                        cx.update_window(window.into(), |_, window, cx| window.dispatch_keystroke(gpui::Keystroke::parse(key).expect("a key"), cx))?;
                        cx.run_until_parked();
                    }
                }
                "gone" => {
                    mac.remove_session("ses_theirs");
                    with(cx, &mut |workspace, window, cx| {
                        workspace.read_at_once(cx);
                        workspace.press_search_result("sessions/ses_theirs", window, cx);
                    })?;
                }
                _ => {}
            }
            cx.advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            for _ in 0..2 {
                cx.update_window(window.into(), |_, window, _| window.refresh())?;
                cx.capture_screenshot(window.into())?;
            }
            let image = cx.capture_screenshot(window.into())?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window.into(), |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}
