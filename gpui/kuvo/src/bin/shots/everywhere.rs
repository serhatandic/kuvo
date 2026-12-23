//! Settings' choices that count on every computer, in each state a page can be in: `every-<state>`,
//! light and dark.

use gpui::{AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::stand_in::settings::{Away, Storage, described_pages};
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_box::transport::{Request, Transport as _};
use kuvo_ui::{Appearance, Theme};
use kuvo_protocol::settings_pages::everywhere::Had;
use serde_json::json;

/// Each state, the place it's on, how tall its window is, and how far down the page it's looked at.
const STATES: &[(&str, &str, f32)] = &[
    ("general", "yours/general", 1000.),
    ("agents", "yours/agents", 1500.),
    ("agents-narrow", "yours/agents", 1500.),
    ("agents-changed", "yours/agents", 1500.),
    ("agents-waits", "yours/agents", 1500.),
    ("agents-main-older", "yours/agents", 1500.),
    ("agents-cant", "yours/agents", 1500.),
    ("agents-older", "yours/agents", 1500.),
    ("permissions", "yours/permissions", 900.),
    ("permissions-changed", "yours/permissions", 900.),
    ("permissions-older", "yours/permissions", 900.),
    ("computer-permissions", "box//permissions", 700.),
    ("before", "box//overview", 900.),
    ("before-many", "box//overview", 900.),
    ("away", "box/key_devbox/overview", 900.),
    ("away-saved", "box/key_devbox/overview", 900.),
    ("reading", "yours/agents", 700.),
    ("unread", "yours/agents", 700.),
    ("unread-elsewhere", "yours/shortcuts", 700.),
    ("search", "yours/general", 900.),
];

fn had(each: &[(&'static str, &str, bool)]) -> Vec<Had> {
    each.iter().map(|&(what, value, says_it_all)| Had { what, value: Some(value.to_owned()), says_it_all }).collect()
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for (state, place, height) in STATES {
        let slug = format!("every-{state}");
        if !only.is_empty() && !only.contains(&slug) {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let mac = StandIn::at(Replies::Never, super::NOW);
            let devbox = mac.peer_box("key_devbox").expect("devbox");
            for each in [&mac, &devbox] {
                each.show_agents();
                for (section, page) in described_pages(Storage::Usual).into_iter().filter(|(section, _)| section["id"] != "archived") {
                    each.add_settings_section(section, page);
                }
            }
            // (What new sessions start with is the default model here.)
            mac.set_config_value(&["model"], json!("anthropic/claude-opus-5-5"));
            let client = BoxClient::new(mac.clone());
            let was = client.settings_page("new-sessions")?.row("thinking").map(|row| row.revision.clone());
            mac.send(&Request { method: "PATCH".into(), path: "kuvo/settings/new-sessions".into(), headers: Vec::new(), body: Some(json!({ "row": "thinking", "value": "high", "was": was })) })?;
            mac.set_everywhere(|said| match *state {
                "agents-changed" => {
                    said.changed.insert("branch-prefix".into(), ("studio-mini".into(), "at 21:40".into(), json!("sam/")));
                    said.changed.insert("subagent-model".into(), ("studio-mini".into(), "just now".into(), json!("anthropic/claude-sonnet-4-5")));
                }
                "agents-waits" => drop(said.waits.insert("branch-prefix".into(), ("studio-mini".into(), false))),
                "agents-main-older" => drop(said.waits.insert("branch-prefix".into(), ("studio-mini".into(), true))),
                "agents-cant" => {
                    said.cant.insert("new-model".into(), "devbox isn’t signed in to Claude Code, so Kuvo picks the model there.".into());
                    said.cant.insert("title-model".into(), "devbox and studio-mini can’t use it, so titles there use the session’s model.".into());
                }
                "agents-older" | "permissions-older" => said.older = vec!["old-mini".into()],
                "permissions-changed" => drop(said.changed.insert("when-shell".into(), ("devbox".into(), "at 21:40".into(), json!("deny")))),
                "before" => said.before = had(&[("default model", "Claude Sonnet 4.5", false), ("branch prefix", "“work/”", false)]),
                "before-many" => said.before = had(&[("default model", "Claude Sonnet 4.5", false), ("branch prefix", "“work/”", false), ("search engine", "DuckDuckGo", false), ("permissions", "3 rules for agents", true)]),
                "away" | "away-saved" => {
                    let waiting = if *state == "away-saved" { vec!["other-computers".to_owned()] } else { Vec::new() };
                    said.aways = vec![Away { key: "key_devbox".into(), name: "devbox".into(), keeps_awake: true, other_computers: *state == "away", waiting }];
                }
                _ => {}
            });
            match *state {
                "unread" | "unread-elsewhere" => mac.settings_readable(false),
                _ => {}
            }
            // (Being read: asked on a thread of its own, as the app does, and not heard from yet.)
            let reading = *state == "reading";
            let window = cx.open_window(size(px(if state.ends_with("-narrow") { 760. } else { 1280. }), px(*height)), |window, cx| cx.new(|cx| Workspace::new(client, reading, window, cx)))?;
            let with = |cx: &mut HeadlessAppContext, does: &mut dyn FnMut(&mut Workspace, &mut gpui::Window, &mut gpui::Context<Workspace>)| -> anyhow::Result<()> {
                cx.update_window(window.into(), |root, window, cx| root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| does(workspace, window, cx)))?;
                Ok(())
            };
            let away = state.starts_with("away");
            with(cx, &mut |workspace, _, cx| {
                workspace.set_now(super::NOW, cx);
                workspace.read_at_once(cx);
            })?;
            if reading {
                // (The window is up before the topic is opened.)
                for _ in 0..10 {
                    cx.run_until_parked();
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            with(cx, &mut |workspace, window, cx| workspace.show_setting(place, window, cx))?;
            if reading {
                // (The words are quiet their first moment, on the wall's clock: drawn past it.)
                cx.update_window(window.into(), |_, window, _| window.refresh())?;
                cx.capture_screenshot(window.into())?;
                std::thread::sleep(std::time::Duration::from_millis(400));
            } else {
                cx.run_until_parked();
                if away {
                    mac.set_away("key_devbox", true);
                    devbox.set_down(true);
                    with(cx, &mut |workspace, _, cx| workspace.read_at_once(cx))?;
                    cx.run_until_parked();
                }
                if *state == "search" {
                    with(cx, &mut |workspace, window, cx| {
                        let view = super::settings(workspace, place, window, cx);
                        view.update(cx, |view, cx| view.search_field().clone().update(cx, |field, cx| field.set_text("command", cx)));
                    })?;
                }
                for _ in 0..2 {
                    cx.advance_clock(std::time::Duration::from_secs(1));
                    cx.run_until_parked();
                }
            }
            cx.update_window(window.into(), |_, window, _| window.refresh())?;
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
