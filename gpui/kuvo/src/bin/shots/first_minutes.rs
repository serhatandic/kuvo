//! The app's first minutes (`first-minutes-*`, all of them `first-minutes`): the example, the plans,
//! joining other computers, what's said about this computer's Kuvo, and the app as it has closed
//! around Chief. Each is gone through as someone would on the test clock, frame by frame, and taken
//! at its moment. `-small` is the smallest window, `-large` a large one, `-text` the largest text, and
//! `-still` with Reduce Motion.

use std::time::Duration;

use gpui::{AnyView, AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, IntoElement, Keystroke, ParentElement as _, Render, Styled as _, div, px, size};
use kuvo::Workspace;
use kuvo::launch::Moving;
use kuvo::opening::{Came, Here, Opening, Screen, Step, Stopped};
use kuvo::stand_in::bots::Free;
use kuvo::stand_in::first_run::Scenario;
use kuvo::stand_in::permissions::Permissions;
use kuvo::stand_in::settings::Ending;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::yours::{self, Change, TextSize};
use kuvo_box::BoxClient;
use kuvo_box::areas::Look;
use kuvo_box::install::{Download, StartFresh};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

use super::NOW;

const PICTURES: &[&str] = &[
    // The example: his hello from near, the three at work, and its question.
    "hello", "example", "asks", "asks-still", "hello-small", "example-small", "asks-small", "asks-text",
    // The plans: before Kuvo is set up, with some and with none signed in to, and what goes on for each.
    "plans-setting-up", "plans", "plans-nobody", "plans-working", "plans-small", "plans-text", "plans-large",
    "plans-code", "plans-ways", "plans-key", "plans-key-wrong", "plans-others", "plans-unread", "plans-free-coming", "plans-free-learns",
    // Their other computers.
    "join", "join-wrong", "join-number", "join-together", "join-allow", "join-allow-waits", "join-allow-missing", "join-allow-small", "join-denied", "join-expired", "join-blocked", "join-offline",
    // What's said about this computer's Kuvo.
    "moving", "moving-asks", "moved", "moved-dropped", "moved-bare", "moved-small", "stopped", "stopped-moving", "stopped-moving-small", "stopped-download", "fresh", "fresh-small", "wiped", "two-setups",
    // The app: closing, what he asks first, with a job at work, with none found, with nobody signed in,
    // and the plans opened over it.
    "closing", "jobs", "jobs-small", "jobs-large", "jobs-text", "jobs-working", "jobs-none", "jobs-unsaid", "jobs-bots", "jobs-nobody", "jobs-nobody-small", "jobs-coming", "over-app",
];

/// What's in the window: the first minutes by themselves, or the app, which has them over it.
struct Root(AnyView);

impl Render for Root {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

struct Play<'a> {
    cx: &'a mut HeadlessAppContext,
    window: AnyWindowHandle,
    alone: Option<Entity<Opening>>,
    app: Option<Entity<Workspace>>,
    mac: StandIn,
}

impl Play<'_> {
    /// `seconds` of the clock, each of its frames drawn.
    fn goes_on(&mut self, seconds: f32) -> anyhow::Result<()> {
        for _ in 0..(seconds * 60.).round() as usize {
            self.cx.advance_clock(Duration::from_micros(16_667));
            self.cx.run_until_parked();
            self.cx.update_window(self.window, |_, window, cx| window.simulate_next_frame(cx))?;
            self.cx.run_until_parked();
        }
        Ok(())
    }

    fn key(&mut self, key: &'static str) -> anyhow::Result<()> {
        let key = Keystroke::parse(key)?;
        self.cx.update_window(self.window, |_, window, cx| {
            window.dispatch_keystroke(key, cx);
        })?;
        self.cx.run_until_parked();
        Ok(())
    }

    fn opening(&mut self) -> Entity<Opening> {
        let over = self.app.as_ref().and_then(|app| app.read_with(self.cx, |app, _| app.opening().cloned()));
        self.alone.clone().or(over).expect("the first minutes")
    }

    fn with(&mut self, does: impl FnOnce(&mut Opening, &mut gpui::Context<Opening>)) {
        self.opening().update(self.cx, does);
        self.cx.run_until_parked();
    }

    fn follow(&mut self, here: Here) {
        self.with(|opening, cx| opening.follow(here, cx));
    }

    fn answers(&mut self) {
        let client = BoxClient::new(self.mac.clone());
        self.follow(Here::Up(client));
    }

    /// Its plans, with whatever is done there.
    fn plans(&mut self) -> anyhow::Result<()> {
        if self.alone.is_some() {
            self.answers();
        }
        self.goes_on(0.3)?;
        self.key("escape")?;
        // (Until what says that Kuvo is set up has gone.)
        self.goes_on(2.8)
    }

    fn press(&mut self, plan: &str) {
        let sign_ins = self.opening().read_with(self.cx, |opening, _| opening.sign_ins().clone());
        sign_ins.update(self.cx, |sign_ins, cx| sign_ins.act(plan, cx));
        self.cx.run_until_parked();
    }

    /// The code's screen, with a code typed and what the other computers answered.
    fn joins(&mut self, state: Option<&str>) -> anyhow::Result<()> {
        self.plans()?;
        self.with(Opening::press_join);
        self.goes_on(0.5)?;
        let form = self.opening().read_with(self.cx, |opening, _| opening.join_form().cloned()).expect("the code's screen");
        form.update(self.cx, |form, cx| form.show_code("k7qm4txw9r2c", cx));
        if let Some(state) = state {
            self.mac.desktop_join_state(state);
            form.update(self.cx, |form, cx| form.hear(cx));
        }
        self.goes_on(0.8)
    }

    fn allows(&mut self, permission: &str) -> anyhow::Result<()> {
        let app = self.app.clone().expect("the app");
        app.read_with(self.cx, |app, _| app.permissions().clone()).update(self.cx, |permissions, cx| permissions.open_settings(permission, cx));
        self.goes_on(1.2)
    }

    /// The way on, and the app as it is a moment after it has closed around him.
    fn starts(&mut self, moment: f32) -> anyhow::Result<()> {
        self.plans()?;
        self.closes(moment)
    }

    fn closes(&mut self, moment: f32) -> anyhow::Result<()> {
        self.with(|opening, cx| opening.start(cx));
        let app = self.app.clone().expect("the app");
        app.update(self.cx, |app, cx| app.read_bots_at_once(cx));
        self.goes_on(moment)
    }

    /// A press on the first job, which one of their agents starts on.
    fn asks_first(&mut self) -> anyhow::Result<()> {
        let app = self.app.clone().expect("the app");
        let job = app.read_with(self.cx, |app, cx| app.first_jobs().expect("the first jobs").read(cx).jobs()[0].clone());
        let jobs = app.read_with(self.cx, |app, _| app.first_jobs().cloned()).expect("the first jobs");
        jobs.update(self.cx, |jobs, cx| jobs.press_job(0, cx));
        self.goes_on(0.8)?;
        self.mac.add_sub_session("ses_chief", "ses_first", "Check my uncommitted changes", NOW + 1., json!({ "kind": "project", "project": job.project, "directory": job.project, "bot": "bot_chief", "agent": "codex", "running": true }));
        self.mac.add_message("ses_chief", json!({ "type": "assistant", "id": "msg_told", "time": { "created": NOW + 2., "completed": NOW + 2. }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": "Codex is going through them now. I’ll tell you what’s missing." }] }));
        app.update(self.cx, |app, cx| {
            app.read_at_once(cx);
            app.read_open_at_once("ses_chief", cx);
        });
        self.goes_on(1.)
    }
}

fn moving(at: u32) -> Moving {
    let steps = ["Checking this Mac", "Copying your sessions and settings", "Bringing your settings along", "Bringing your sessions up to date", "Pointing everything at its new place", "Checking nothing is missing", "Getting ready", "Handing over your keys", "Putting everything in place", "Reconnecting your worktrees", "Finishing up"];
    Moving { steps: steps.iter().enumerate().map(|(ix, title)| (format!("step{ix}"), (*title).into())).collect(), at: Some(at), of: Some(11), title: Some(steps[at as usize - 1].into()), ..Moving::default() }
}

fn stopped(line: &'static str, message: &'static str) -> Stopped {
    Stopped { line: line.into(), message: message.into(), ..Stopped::default() }
}

/// A move that couldn't be made, with the way around it as a Mac's box words it.
fn move_stopped() -> Screen {
    let fresh = StartFresh {
        title: "Start fresh on this Mac?".into(),
        says: vec![
            "Kuvo opens empty, without your sessions, bots, group chats, projects and settings.".into(),
            "Nothing is deleted: it all stays on this Mac, in ~/Library/Application Support/run.kuvo.code.".into(),
            "Kuvo won’t bring them over later by itself. The computers you added join again on their own.".into(),
        ],
        confirm: "Start Fresh".into(),
    };
    Screen::Stopped(Stopped { fresh: Some(fresh), at: Some(("Bringing your sessions up to date".into(), 4, 11)), ..stopped("Your sessions couldn’t be moved.", "This Mac has 2.1 GB free, and moving needs 6.4 GB. Free up some space, then try again.") })
}

/// What a move brought.
fn came(count: usize) -> Came {
    let bots = [("Mira", "sky", "blob", "calm"), ("Release", "coral", "round", "bright"), ("Docs", "green", "square", "sleepy"), ("Night Watch", "violet", "round", "calm"), ("Support", "amber", "blob", "bright"), ("Foreman", "teal", "square", "calm"), ("Inbox", "sky", "round", "calm"), ("Garden", "coral", "round", "calm")];
    let bots = bots.iter().take(count).enumerate().map(|(ix, (name, color, shape, face))| (format!("bot_{ix}"), (*name).into(), Look { color: (*color).into(), shape: (*shape).into(), face: (*face).into(), material: None }));
    Came { bots: bots.collect(), sessions: 214, projects: 9 }
}

fn scenario(state: &str) -> Scenario {
    match state {
        "plans-nobody" | "plans-code" | "plans-free-coming" | "plans-free-learns" | "jobs-nobody" | "jobs-coming" => Scenario::Nothing,
        _ => Scenario::Mixed,
    }
}

/// Whether it's seen with the app behind it.
fn in_app(state: &str) -> bool {
    state.starts_with("jobs") || state.starts_with("join-allow") || matches!(state, "closing" | "over-app" | "plans-nobody" | "plans-free-coming" | "plans-free-learns")
}

/// What its box says from the start.
fn prepares(mac: &StandIn, state: &str) {
    if in_app(state) {
        mac.with_chief(scenario(state) != Scenario::Nothing);
    }
    match state {
        "jobs-none" => mac.set_first_run(|run| run.jobs = Some(0)),
        "jobs-unsaid" => mac.set_first_run(|run| run.jobs = None),
        "jobs-nobody" | "jobs-coming" => mac.set_first_run(|run| run.jobs = Some(3)),
        "jobs-bots" => mac.bot_import(),
        "plans-unread" => mac.agents_running(false),
        state if state.starts_with("join-allow") => mac.set_permissions(|permissions| *permissions = Permissions::nothing_allowed()),
        _ => {}
    }
}

/// `state`, gone through until its moment.
fn plays(play: &mut Play, state: &str) -> anyhow::Result<()> {
    if play.alone.is_some() {
        play.follow(Here::SettingUp);
    }
    match state {
        "hello" => play.goes_on(2.2),
        "example" => play.goes_on(6.9),
        "asks" => play.goes_on(11.9),
        "plans-setting-up" => {
            play.goes_on(0.4)?;
            play.key("escape")?;
            play.goes_on(1.6)
        }
        "plans" | "plans-nobody" | "plans-unread" => play.plans(),
        "plans-working" => {
            play.plans()?;
            play.press("agent-cursor");
            play.goes_on(0.3)?;
            play.mac.end_sign_ins(Ending::Failed, Some("Grok turned the sign-in down. Try again."));
            play.goes_on(3.)?;
            let sign_ins = play.opening().read_with(play.cx, |opening, _| opening.sign_ins().clone());
            sign_ins.update(play.cx, |sign_ins, cx| sign_ins.show_installing("agent-antigravity", cx));
            play.goes_on(0.8)
        }
        "plans-code" | "plans-ways" => {
            play.plans()?;
            play.press(if state == "plans-code" { "agent-claude-code" } else { "account-github-copilot" });
            play.goes_on(0.8)
        }
        "plans-key" | "plans-key-wrong" => {
            play.plans()?;
            play.with(|opening, cx| opening.list().update(cx, |list, cx| list.press_maker("alibaba-coding-plan", cx)));
            play.goes_on(0.6)?;
            if state == "plans-key-wrong" {
                // (The one key the stand-in turns down.)
                for key in ["w", "r", "o", "n", "g", "enter"] {
                    play.key(key)?;
                }
            }
            play.goes_on(0.6)
        }
        "plans-others" => {
            play.plans()?;
            play.with(|opening, cx| opening.list().update(cx, |list, cx| list.press_others(cx)));
            play.goes_on(0.8)
        }
        "plans-free-coming" | "plans-free-learns" => {
            play.plans()?;
            play.mac.set_chief(|chief| chief.free = if state == "plans-free-learns" { Free::Learns } else { Free::Coming });
            let app = play.app.clone().expect("the app");
            app.update(play.cx, |app, cx| app.read_bots_at_once(cx));
            play.goes_on(0.8)
        }
        "join" => play.joins(None),
        "join-wrong" => play.joins(Some("invalid")),
        "join-number" => play.joins(Some("waiting")),
        "join-together" => play.joins(Some("joined")),
        "join-denied" => play.joins(Some("denied")),
        "join-expired" => play.joins(Some("expired")),
        "join-blocked" => play.joins(Some("blocked")),
        "join-offline" => play.joins(Some("offline")),
        "join-allow" => play.joins(Some("joined")),
        "join-allow-waits" => {
            play.joins(Some("joined"))?;
            play.allows("screenRecording")
        }
        "join-allow-missing" => {
            play.joins(Some("joined"))?;
            play.mac.set_permissions(|permissions| (permissions.screen_recording, permissions.missing) = (true, Some("accessibility".into())));
            play.allows("accessibility")
        }
        "moving" => {
            play.follow(Here::Says(Screen::Moving(moving(4))));
            play.goes_on(4.6)
        }
        "moving-asks" => {
            play.follow(Here::Says(Screen::Moving(Moving { waits: Some("Kuvo is waiting for you: macOS asks whether it may use this Mac’s keys. Enter your Mac’s password and click Always Allow.".into()), ..moving(8) })));
            play.goes_on(4.6)
        }
        "moved" | "moved-dropped" | "moved-bare" => {
            play.follow(Here::Says(Screen::Moving(moving(11))));
            play.goes_on(4.2)?;
            let dropped = if state == "moved-dropped" { vec!["Your browsing history moves to Kuvo. You’ll need to sign in to websites again.".into(), "“Weather” is a skill this Kuvo doesn’t have: add it again in Marketplace.".into()] } else { Vec::new() };
            play.follow(Here::Says(Screen::Moved { dropped }));
            play.with(|opening, cx| opening.set_came(came(match state { "moved" => 6, "moved-dropped" => 8, _ => 0 }), cx));
            play.goes_on(1.6)
        }
        "stopped" => {
            play.goes_on(3.)?;
            play.follow(Here::Says(Screen::Stopped(stopped("Kuvo couldn’t be set up.", "This Mac is offline, so Kuvo’s engine can’t be downloaded. Connect to the internet, then try again."))));
            play.goes_on(1.6)
        }
        "stopped-moving" | "fresh" => {
            play.follow(Here::Says(Screen::Moving(moving(4))));
            play.goes_on(4.2)?;
            play.follow(Here::Says(move_stopped()));
            play.goes_on(0.8)?;
            if state == "fresh" {
                play.with(Opening::press_fresh);
            }
            play.goes_on(0.8)
        }
        "stopped-download" => {
            let download = Download { label: "Download Kuvo 0.8.0".into(), url: "https://kuvo.run".into() };
            play.follow(Here::Says(Screen::Stopped(Stopped { download: Some(download), ..stopped("Your sessions couldn’t be moved.", "This Mac has an earlier Kuvo Code: it moves to Kuvo 0.8.0 first, then updates to this version.") })));
            play.goes_on(4.6)
        }
        "wiped" => {
            play.follow(Here::Says(Screen::Wiped));
            play.goes_on(4.6)
        }
        "two-setups" => {
            play.follow(Here::Says(Screen::Left("This Mac has two setups of Kuvo. The one you used last is open; the other, in ~/Library/Application Support/Kuvo Code, stays as it is.".into())));
            play.answers();
            play.goes_on(4.6)
        }
        "closing" => play.starts(0.42),
        "jobs" | "jobs-none" | "jobs-unsaid" | "jobs-bots" | "jobs-nobody" => play.starts(2.6),
        "jobs-working" => {
            play.starts(2.4)?;
            play.asks_first()
        }
        "jobs-coming" => {
            play.mac.hold_agent_installs();
            play.plans()?;
            play.press("agent-codex-cli");
            play.mac.set_chief(|chief| chief.comes = Some("Codex".into()));
            play.goes_on(0.4)?;
            play.closes(2.6)
        }
        "over-app" => {
            play.starts(2.4)?;
            let app = play.app.clone().expect("the app");
            app.update(play.cx, |app, cx| app.open_plans(cx));
            play.goes_on(0.8)
        }
        other => anyhow::bail!("no picture of the first minutes is called {other}"),
    }
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for picture in PICTURES {
        let slug = format!("first-minutes-{picture}");
        if !only.is_empty() && !only.iter().any(|only| *only == slug || only == "first-minutes") {
            continue;
        }
        let (mut state, mut room, mut text, mut still) = (*picture, (1240., 820.), TextSize::default(), false);
        for (ending, change) in [("-small", 0), ("-large", 1), ("-text", 2), ("-still", 3)] {
            let Some(rest) = state.strip_suffix(ending) else { continue };
            state = rest;
            match change {
                0 => room = (720., 480.),
                1 => room = (1728., 1080.),
                2 => text = TextSize::ALL[TextSize::ALL.len() - 1],
                _ => still = true,
            }
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| {
                // (Each is a device on which nobody has used the app.)
                yours::init(None, cx);
                yours::change(Change::TextSize(text), cx);
                cx.set_reduce_motion(still);
                Theme::set_appearance(appearance, cx);
            });
            let mac = StandIn::first_run(Replies::Never, NOW, scenario(state));
            prepares(&mac, state);
            let (mut alone, mut app) = (None, None);
            let client = BoxClient::new(mac.clone());
            let window = cx.open_window(size(px(room.0), px(room.1)), |window, cx| {
                let view: AnyView = if in_app(state) {
                    let view = cx.new(|cx| Workspace::new(client, false, window, cx));
                    view.update(cx, |app, cx| {
                        app.set_now(NOW, cx);
                        app.read_at_once(cx);
                    });
                    app.insert(view).clone().into()
                } else {
                    alone.insert(cx.new(|cx| Opening::new(Step::Hello, false, cx))).clone().into()
                };
                cx.new(|_| Root(view))
            })?;
            let mut play = Play { cx: &mut *cx, window: window.into(), alone, app, mac };
            play.cx.run_until_parked();
            plays(&mut play, state)?;
            let image = cx.capture_screenshot(window.into())?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window.into(), |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_reduce_motion(false);
    });
    Ok(())
}
