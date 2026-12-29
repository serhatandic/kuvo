//! A project's session taken along to another of your computers and home again, at each step:
//! between two ordinary computers, this Mac and a Windows PC (`trip-<state>`), and between this Mac
//! and a sandbox (`trip-sandbox-<state>`).

use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::stand_in::settings::Ending;
use kuvo::stand_in::sign_in_waits::{CLAUDE, CODEX};
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_box::moves::{Kind, Target};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

use super::NOW;

const SESSION: &str = "ses_signup";
const PC: &str = "key_devbox";
const STATES: [&str; 31] = [
    "runs-on", "refused", "before", "before-one", "keep-open", "close", "stays", "there", "away", "morning", "runs-home", "home-away", "home", "home-left", "home-quiet", "both", "combined", "waits", "failed",
    "sign-in", "signs-in", "sign-in-stopped", "checking", "checking-slow", "check-refused", "one-cant", "names-changed", "home-gone", "home-separate", "home-uncounted", "older-copy",
];
/// Those that leave, once their question is answered.
const LEAVES: [&str; 9] = ["keep-open", "close", "stays", "there", "failed", "checking", "checking-slow", "check-refused", "one-cant"];

fn project(state: &str) -> Value {
    let mut project = json!({
        "name": "Website", "words": "Claude Code finishes its current step, then goes on there.",
        "sessions": [
            { "id": "ses_dark", "title": "Dark mode for the settings page", "working": true },
            { "id": "ses_cms", "title": "Move the blog to the new CMS", "working": true },
        ],
        "stops": [{ "session": SESSION, "command": "npm run dev" }],
        "env": { "files": [".env", ".env.local"] },
    });
    if state == "before-one" {
        project["sessions"].as_array_mut().expect("its others").truncate(1);
    }
    project
}

fn landing(state: &str, other: &str) -> Option<Value> {
    let undo = json!([{ "id": "undo", "label": "Undo" }]);
    Some(match state {
        "home" => json!({ "id": "lnd_1", "state": "landed", "title": "Back on This Mac", "words": "4 files changed in Website.", "files": 4, "actions": undo }),
        "home-left" => json!({ "id": "lnd_1", "state": "landed", "title": "Back on This Mac", "words": "4 files changed in Website.", "files": 4, "actions": undo, "from": other, "stays": { "files": ["assets/latest"], "count": 4 } }),
        "home-quiet" => json!({ "id": "lnd_1", "state": "landed", "title": "Back on This Mac", "words": "4 files changed in Website.", "files": 4, "quiet": true, "actions": undo }),
        "both" => json!({ "id": "lnd_1", "state": "combining", "title": "You both changed 2 files", "words": "Claude Code is combining SignupForm.tsx and errors.ts. Your folder stays as it is until that’s done.", "files": 4, "actions": [] }),
        "combined" => json!({ "id": "lnd_1", "state": "landed", "title": "Back on This Mac", "words": "4 files changed in Website, 2 of them combined with yours.", "files": 4, "actions": undo }),
        "waits" => json!({ "id": "lnd_1", "state": "waits", "title": "You both changed 2 files", "words": "Claude Code couldn’t combine them.", "why": "It’s at its limit until 3:00 PM.", "files": 4, "actions": [{ "id": "retry", "label": "Try Again" }] }),
        "home-gone" => json!({ "id": "lnd_1", "state": "waits", "title": "Website’s folder isn’t on This Mac any more", "words": "What came home waits for it.", "actions": [{ "id": "retry", "label": "Try Again" }, { "id": "separateFolder", "label": "Use a Separate Folder" }] }),
        "home-separate" => json!({ "id": "lnd_1", "state": "landed", "title": "Back on This Mac", "words": "Website is in a folder of its own now, Website 2.", "actions": undo }),
        "home-uncounted" => json!({ "id": "lnd_1", "state": "landing", "title": "Putting the changes into Website", "words": "Your files are saved first.", "actions": [] }),
        _ => return None,
    })
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &Path) -> anyhow::Result<()> {
    for (state, other, of) in ["Office PC", "Sandbox"].into_iter().zip(["trip", "trip-sandbox"]).flat_map(|(other, of)| STATES.map(|state| (state, other, of))) {
        let slug = format!("{of}-{state}");
        if !only.is_empty() && !only.iter().any(|one| *one == slug || one == of) {
            continue;
        }
        let refusal = if other == "Sandbox" { "Sandbox has 2 GB free. Website needs 3 GB.".to_owned() } else { format!("{other} doesn’t have Git yet. Install it there, then take the session along.") };
        for (appearance, width) in [(Appearance::Light, 1180.), (Appearance::Dark, 1180.), (Appearance::Light, 720.)] {
            cx.update(|cx| {
                use kuvo::yours::{Change, TextSize, change};
                Theme::set_appearance(appearance, cx);
                kuvo::plan_list::sign_ins::forget_all(cx);
                change(Change::TextSize(TextSize::Default), cx);
                change(Change::SidebarWidth(kuvo::sidebar::WIDTH), cx);
            });
            let mac = StandIn::at(Replies::Never, NOW);
            let pc = mac.peer_box(PC).expect("its other computer");
            pc.set_name(other);
            mac.share_setup_lists();
            mac.set_trips(project(state));
            mac.newer_than_today();
            mac.set_queue(SESSION, Vec::new());
            let away = matches!(state, "away" | "morning" | "runs-home" | "home-away");
            let rests = matches!(state, "morning" | "runs-home" | "home-away" | "home" | "home-left" | "home-quiet" | "combined" | "waits");
            mac.set_running(SESSION, !rests);
            mac.set_facts(SESSION, |facts| facts["running"] = json!(!rests));
            if state == "refused" {
                mac.trip_refused(PC, &refusal);
            }
            match state {
                "sign-in" | "signs-in" | "sign-in-stopped" => {
                    pc.settings(|settings| settings.agents_stand(&[], &["claude-code", "codex-cli"]));
                    mac.trip_needs(PC, if state == "sign-in-stopped" { CODEX } else { CLAUDE });
                }
                "checking" | "checking-slow" | "check-refused" => mac.trip_checks(true),
                "one-cant" => mac.trip_refuses_next(json!({ "title": "“Dark mode for the settings page” can’t go yet", "message": "It waits for your answer. All of them are still here.", "reason": "session", "field": "ses_dark" })),
                "older-copy" => mac.set_project(SESSION, Some(json!({
                    "placement": "plc_1", "computer": PC, "directory": "/home/kuvo/website", "state": "ready",
                    "shown": { "tone": "quiet", "words": format!("This copy was made by an older version. Its files stay on {other}."), "card": false },
                }))),
                _ => {}
            }
            mac.set_landing(SESSION, landing(state, other));
            let client = BoxClient::new(mac.clone());
            if away {
                client.connect().expect("the stand-in answers");
                client.begin_move(&Target::new(Kind::Chat, SESSION), PC, Some(&Default::default()), None).expect("it goes");
                mac.trip_ends(json!({ "state": "done", "message": "It’s there." }));
                if state == "home-away" {
                    pc.trip_refused("key_stand_in", "This Mac isn’t connected.");
                }
                let home = json!({ "home": { "computer": "key_stand_in", "name": "This Mac", "trip": "trp_1" } });
                mac.set_project(SESSION, Some(home.clone()));
                pc.set_project(SESSION, Some(home));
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
            if matches!(state, "runs-on" | "refused" | "before" | "before-one" | "runs-home" | "home-away" | "sign-in" | "signs-in" | "sign-in-stopped" | "names-changed") || LEAVES.contains(&state) {
                on(cx, &mut |workspace, window, cx| {
                    let composer = workspace.conversation().expect("a conversation").read(cx).composer().clone();
                    composer.update(cx, |composer, cx| composer.open_runs_on(window, cx));
                })?;
                frames(cx, 30)?;
            }
            if matches!(state, "before" | "before-one" | "sign-in" | "signs-in" | "sign-in-stopped" | "names-changed") || LEAVES.contains(&state) {
                // (Its first other computer.)
                for key in ["down", "down", "enter"] {
                    cx.update_window(window, |_, window, cx| window.dispatch_keystroke(gpui::Keystroke::parse(key).expect("a key"), cx))?;
                    frames(cx, 4)?;
                }
            }
            if matches!(state, "signs-in" | "sign-in-stopped") {
                on(cx, &mut |workspace, _, cx| {
                    let list = workspace.opening().expect("the plans").read(cx).list().clone();
                    list.update(cx, |list, cx| list.sign_in(if state == "sign-in-stopped" { "agent-codex-cli" } else { "agent-claude-code" }, cx));
                    workspace.drop_opening(cx);
                })?;
                if state == "sign-in-stopped" {
                    pc.end_sign_ins(Ending::Expired, None);
                }
                frames(cx, 180)?;
            }
            if state == "names-changed" {
                let mut changed = project(state);
                changed["env"]["files"] = json!([".env", ".env.local", "api/.env", "api/.env.production"]);
                mac.set_trip_project(changed);
                on(cx, &mut |workspace, _, cx| workspace.moves().clone().update(cx, |moves, cx| moves.answer_with_settings(&Target::new(Kind::Chat, SESSION), cx)))?;
                cx.run_until_parked();
            }
            if LEAVES.contains(&state) {
                let target = Target::new(Kind::Chat, SESSION);
                on(cx, &mut |workspace, _, cx| workspace.moves().clone().update(cx, |moves, cx| moves.answer(&target, true, cx)))?;
                cx.run_until_parked();
                match state {
                    "checking" | "checking-slow" | "one-cant" => {}
                    "check-refused" => mac.trip_ends(json!({ "state": "failed", "message": refusal })),
                    "keep-open" => mac.trip_says(json!({ "phase": "sending", "percent": 45, "progress": format!("Website is going to {other}… 45%") })),
                    "close" => mac.trip_ends(json!({ "state": "done", "title": "You can close your laptop", "message": format!("Claude Code keeps working on {other}.") })),
                    "stays" => mac.trip_ends(json!({ "state": "done", "title": "You can close your laptop", "message": format!("Claude Code keeps working on {other}."), "stays": { "files": [".env", ".env.local", "assets/latest", "vendor/theme", "config/local.json"], "count": 6 } })),
                    // (Left from a computer that's no laptop.)
                    "there" => mac.trip_ends(json!({ "state": "done", "title": format!("It’s on {other} now"), "message": "Claude Code keeps working there." })),
                    _ => mac.trip_ends(json!({ "state": "failed", "title": "The session is still on This Mac", "message": format!("{other} didn’t answer.") })),
                }
                on(cx, &mut |workspace, _, cx| workspace.moves().clone().update(cx, |moves, cx| moves.read_receipt_at_once(&target, cx)))?;
            }
            frames(cx, if state == "checking" { 10 } else { 90 })?;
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
