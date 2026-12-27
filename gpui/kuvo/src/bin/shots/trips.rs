//! A project's session taken along to another of your computers and home again, at each step
//! (`trip-<state>`), between two ordinary computers: this Mac and a Windows PC.

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_box::moves::{Kind, Target};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

use super::NOW;

const SESSION: &str = "ses_signup";
const PC: &str = "key_devbox";
const STATES: [&str; 13] = [
    "runs-on", "refused", "before", "keep-open", "close", "there", "morning", "home-away", "home", "home-quiet", "both", "waits", "failed",
];

fn project() -> Value {
    json!({
        "name": "Website", "words": "Claude Code finishes its current step, then goes on there.",
        "sessions": [
            { "id": "ses_dark", "title": "Dark mode for the settings page", "working": true },
            { "id": "ses_cms", "title": "Move the blog to the new CMS", "working": true },
        ],
        "stops": [{ "session": SESSION, "command": "npm run dev" }],
        "env": { "files": [".env", ".env.local"] },
    })
}

fn landing(state: &str) -> Option<Value> {
    let undo = json!([{ "id": "undo", "label": "Undo" }]);
    Some(match state {
        "home" => json!({ "id": "lnd_1", "state": "landed", "title": "Back on This Mac", "words": "4 files changed in Website.", "files": 4, "actions": undo }),
        "home-quiet" => json!({ "id": "lnd_1", "state": "landed", "title": "Back on This Mac", "words": "4 files changed in Website.", "files": 4, "quiet": true, "actions": undo }),
        "both" => json!({ "id": "lnd_1", "state": "combining", "title": "You both changed 2 files", "words": "Claude Code is combining SignupForm.tsx and errors.ts. Your folder stays as it is until that’s done.", "files": 4, "actions": [] }),
        "waits" => json!({ "id": "lnd_1", "state": "waits", "title": "You both changed 2 files", "words": "Claude Code couldn’t combine them.", "why": "It’s at its limit until 3:00 PM.", "files": 4, "actions": [{ "id": "retry", "label": "Try Again" }] }),
        _ => return None,
    })
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &Path) -> anyhow::Result<()> {
    for state in STATES {
        let slug = format!("trip-{state}");
        if !only.is_empty() && !only.iter().any(|one| *one == slug || one == "trip") {
            continue;
        }
        for (appearance, width) in [(Appearance::Light, 1180.), (Appearance::Dark, 1180.), (Appearance::Light, 720.)] {
            cx.update(|cx| {
                use kuvo::yours::{Change, TextSize, change};
                Theme::set_appearance(appearance, cx);
                change(Change::TextSize(TextSize::Default), cx);
                change(Change::SidebarWidth(kuvo::sidebar::WIDTH), cx);
            });
            let mac = StandIn::at(Replies::Never, NOW);
            let pc = mac.peer_box(PC).expect("its other computer");
            pc.set_name("Office PC");
            mac.share_setup_lists();
            mac.set_trips(project());
            mac.newer_than_today();
            mac.set_queue(SESSION, Vec::new());
            let rests = matches!(state, "morning" | "home-away" | "home" | "home-quiet" | "waits");
            mac.set_running(SESSION, !rests);
            mac.set_facts(SESSION, |facts| facts["running"] = json!(!rests));
            if state == "refused" {
                mac.trip_refused(PC, "Office PC doesn’t have Git yet. Install it there, then take the session along.");
            }
            mac.set_landing(SESSION, landing(state));
            let client = BoxClient::new(mac.clone());
            if rests && landing(state).is_none() {
                client.connect().expect("the stand-in answers");
                client.begin_move(&Target::new(Kind::Chat, SESSION), PC, Some(&Default::default())).expect("it goes");
                mac.trip_ends(json!({ "state": "done", "message": "It’s there." }));
                let can = state == "morning";
                let away = json!({ "home": {
                    "computer": "key_stand_in", "name": "This Mac", "trip": "trp_1", "state": "changed", "files": 4, "commits": 0, "sessions": [],
                    "words": "Office PC changed 4 files in Website", "can": can, "why": if can { None } else { Some("This Mac isn’t connected.") },
                } });
                mac.set_project(SESSION, Some(away.clone()));
                pc.set_project(SESSION, Some(away));
            }
            let window: AnyWindowHandle = cx.open_window(size(px(width), px(if width < 1000. { 820. } else { 1100. })), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?.into();
            let on = |cx: &mut HeadlessAppContext, act: &mut dyn FnMut(&mut Workspace, &mut gpui::Window, &mut gpui::Context<Workspace>)| {
                cx.update_window(window, |root, window, cx| {
                    root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| act(workspace, window, cx));
                })
            };
            on(cx, &mut |workspace, window, cx| {
                workspace.set_now(NOW, cx);
                workspace.read_at_once(cx);
                workspace.open_read_at_once(SESSION, window, cx);
            })?;
            cx.run_until_parked();
            let ahead = Instant::now().saturating_duration_since(cx.background_executor().now());
            cx.advance_clock(ahead);
            let frames = |cx: &mut HeadlessAppContext, count: usize| -> anyhow::Result<()> {
                for _ in 0..count {
                    cx.advance_clock(Duration::from_micros(16_667));
                    cx.run_until_parked();
                    cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))?;
                    cx.run_until_parked();
                }
                Ok(())
            };
            frames(cx, 30)?;
            if matches!(state, "runs-on" | "refused" | "before" | "keep-open" | "close" | "there" | "failed") {
                on(cx, &mut |workspace, window, cx| {
                    let composer = workspace.conversation().expect("a conversation").read(cx).composer().clone();
                    composer.update(cx, |composer, cx| composer.open_runs_on(window, cx));
                })?;
                frames(cx, 30)?;
            }
            if matches!(state, "before" | "keep-open" | "close" | "there" | "failed") {
                // (Its first other computer: Office PC.)
                for key in ["down", "down", "enter"] {
                    cx.update_window(window, |_, window, cx| window.dispatch_keystroke(gpui::Keystroke::parse(key).expect("a key"), cx))?;
                    frames(cx, 4)?;
                }
            }
            if matches!(state, "keep-open" | "close" | "there" | "failed") {
                let target = Target::new(Kind::Chat, SESSION);
                on(cx, &mut |workspace, _, cx| workspace.moves().clone().update(cx, |moves, cx| moves.answer(&target, true, cx)))?;
                cx.run_until_parked();
                match state {
                    "keep-open" => mac.trip_says(json!({ "phase": "sending", "percent": 45, "progress": "Website is going to Office PC… 45%" })),
                    "close" => mac.trip_ends(json!({ "state": "done", "title": "You can close your laptop", "message": "Claude Code keeps working on Office PC." })),
                    // (Left from a computer that's no laptop.)
                    "there" => mac.trip_ends(json!({ "state": "done", "title": "It’s on Office PC now", "message": "Claude Code keeps working there." })),
                    _ => mac.trip_ends(json!({ "state": "failed", "title": "The session is still on This Mac", "message": "Office PC didn’t answer." })),
                }
                on(cx, &mut |workspace, _, cx| workspace.moves().clone().update(cx, |moves, cx| moves.read_receipt_at_once(&target, cx)))?;
            }
            frames(cx, 90)?;
            let image = cx.capture_screenshot(window)?;
            let narrow = if width < 1000. { "-narrow" } else { "" };
            let name = format!("{slug}{narrow}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window, |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}
