//! Signing in where it's missing (`sign-in-waits-*`, all of them `sign-in-waits`): the bar at the
//! message box with each thing that goes on in it, and the list of plans everywhere it opens.

use std::time::Duration;

use gpui::{AppContext as _, Entity, HeadlessAppContext, WindowHandle, px, size};
use kuvo::Workspace;
use kuvo::area::Area;
use kuvo::composer::Composer;
use kuvo::plan_list::PlansAsked;
use kuvo::stand_in::moves::Scenario;
use kuvo::stand_in::settings::Ending;
use kuvo::stand_in::sign_in_waits::{Agent, CLAUDE, CLAUDE_AT_WORK, CODEX, OPENROUTER};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::yours;
use kuvo_box::BoxClient;
use kuvo_box::moves::{Kind as MoveKind, Target as MoveTarget};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

use super::NOW;

const CHAT: &str = "ses_recipes";
const DEVBOX: &str = "key_devbox";

const PICTURES: &[&str] = &[
    // In a conversation: what's missing, and what goes on.
    "chat", "chat-waits", "chat-browser", "chat-code", "chat-put-away", "chat-key", "chat-installing", "chat-failed", "chat-named", "chat-again", "chat-small", "stopped-turn",
    // Where something new is started, and with no agent anywhere.
    "new-bot", "new-session", "new-elsewhere", "nobody",
    // The model picker, beside agents that run and without.
    "picker", "picker-pointed", "picker-out", "picker-installs", "picker-browser", "picker-code", "picker-signed-in", "picker-failed", "picker-account", "picker-accounts", "picker-search", "picker-elsewhere", "picker-none", "picker-nobody",
    // A bot on its way to a computer where its agent isn't signed in.
    "move",
    // The list.
    "another-plan", "add-account", "computer", "computer-browser", "computer-code", "computer-ready", "computer-unknown",
];

struct Play<'a> {
    cx: &'a mut HeadlessAppContext,
    window: WindowHandle<Workspace>,
    mac: StandIn,
}

impl Play<'_> {
    fn goes_on(&mut self, seconds: f32) -> anyhow::Result<()> {
        for _ in 0..(seconds * 60.).round() as usize {
            self.cx.advance_clock(Duration::from_micros(16_667));
            self.cx.run_until_parked();
            self.cx.update_window(self.window.into(), |_, window, cx| window.simulate_next_frame(cx))?;
            self.cx.run_until_parked();
        }
        Ok(())
    }

    fn with<T>(&mut self, does: impl FnOnce(&mut Workspace, &mut gpui::Window, &mut gpui::Context<Workspace>) -> T) -> anyhow::Result<T> {
        let done = self.window.update(self.cx, does)?;
        self.cx.run_until_parked();
        Ok(done)
    }

    fn chat(&mut self) -> anyhow::Result<Entity<Composer>> {
        self.with(|app, window, cx| app.open_read_at_once(CHAT, window, cx))?;
        self.goes_on(0.4)?;
        self.with(|app, _, cx| app.conversation().expect("the chat").read(cx).composer().clone())
    }

    fn signs_in(&mut self, composer: &Entity<Composer>) -> anyhow::Result<()> {
        let bar = composer.read_with(self.cx, |composer, _| composer.sign_in_bar_shown()).expect("the bar");
        bar.update(self.cx, |bar, cx| bar.sign_in(cx));
        self.goes_on(0.8)
    }

    fn new_bot(&mut self) -> anyhow::Result<Entity<Composer>> {
        let page = self.with(|app, window, cx| {
            app.show_area(Area::Bots, window, cx);
            app.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()).expect("Bots")
        })?;
        let new = page.update(self.cx, |page, cx| {
            page.show(Some("new"), cx);
            page.new_bot(cx)
        });
        self.goes_on(0.4)?;
        Ok(new.read_with(self.cx, |new, _| new.composer().clone()))
    }

    fn plans(&mut self, asked: PlansAsked) -> anyhow::Result<()> {
        self.with(|app, _, cx| app.open_plans_on(&asked, cx))?;
        self.goes_on(3.)
    }

    /// The page of a computer of theirs, and a press on one of its plans.
    fn computer(&mut self, press: Option<&str>) -> anyhow::Result<()> {
        self.with(|app, window, cx| app.show_computer(Some(DEVBOX), window, cx))?;
        self.goes_on(0.6)?;
        if let Some(plan) = press {
            let settings = self.with(|app, _, cx| app.area_view(Area::Settings).and_then(|view| view.read(cx).settings()).cloned())?.expect("Settings");
            let list = settings.read_with(self.cx, |settings, cx| settings.plans().expect("its plans").read(cx).list().clone());
            list.update(self.cx, |list, cx| list.sign_in(plan, cx));
            self.goes_on(0.8)?;
        }
        Ok(())
    }
}

/// What its box says from the start.
fn prepares(mac: &StandIn, state: &str) {
    let stands = |ready: &[&str], out: &[&str]| mac.settings(|settings| settings.agents_stand(ready, out));
    match state {
        "chat" | "chat-code" | "chat-put-away" | "chat-small" | "another-plan" => {
            stands(&["codex-cli"], &["claude-code"]);
            mac.waits_for(CHAT, CLAUDE);
        }
        "chat-waits" | "chat-browser" | "chat-failed" => {
            stands(&["claude-code"], &["codex-cli"]);
            mac.waits_for(CHAT, CODEX);
            mac.hold_in_queue(CHAT, "What about Sunday?");
        }
        "chat-again" => {
            stands(&["claude-code", "codex-cli"], &[]);
            mac.waits_for(CHAT, Agent { ended: true, ..CLAUDE });
            mac.hold_in_queue(CHAT, "What about Sunday?");
            mac.refuses_again(CHAT);
        }
        "chat-installing" => {
            stands(&["claude-code"], &[]);
            mac.waits_for(CHAT, Agent { first: "install", ..CODEX });
            mac.settings(|settings| settings.hold_installs = true);
        }
        "chat-key" => {
            stands(&["codex-cli"], &[]);
            mac.waits_for(CHAT, OPENROUTER);
        }
        "chat-named" => {
            mac.settings(|settings| settings.sign_out("claude-code@w0rk1a2b"));
            mac.waits_for(CHAT, CLAUDE_AT_WORK);
        }
        "stopped-turn" => {
            stands(&["codex-cli"], &["claude-code"]);
            mac.waits_for(CHAT, Agent { ended: true, ..CLAUDE });
            mac.add_message(CHAT, json!({ "type": "user", "id": "waits_u", "time": { "created": NOW - 60_000. }, "text": "And for eight people?", "metadata": { "kuvo": { "person": true } } }));
            mac.add_message(CHAT, json!({ "type": "idle", "id": "waits_i", "time": { "created": NOW - 58_000. }, "outcome": "failed", "line": "Claude Code is signed out.", "tone": "danger",
                "metadata": { "kuvo": { "stop": { "kind": "signin", "actions": [{ "id": "signInAgain", "account": "claude-code", "side": "agents", "label": "Sign In Again", "name": "Claude Code" }] } } } }));
        }
        "picker-none" | "new-bot" | "new-session" => {
            stands(&[], &["claude-code", "codex-cli"]);
            mac.agents_to_sign_in(&[CLAUDE, CODEX]);
        }
        "move" => mac.set_move_scenario(Scenario::SignedOutThere),
        "picker-account" | "picker-accounts" => {
            mac.claude_accounts(&[("sam@example.com", Some("Max"))]);
            mac.settings(|settings| settings.sign_out("claude-code@w0rk1a2b"));
            mac.agent_to_sign_in(CLAUDE_AT_WORK);
        }
        "picker-elsewhere" => {
            let devbox = mac.peer_box(DEVBOX).expect("devbox");
            devbox.settings(|settings| settings.agents_stand(&["claude-code"], &["codex-cli"]));
            devbox.agent_to_sign_in(CODEX);
        }
        state if state.starts_with("picker") && state != "picker-nobody" => {
            stands(&["claude-code"], &["codex-cli"]);
            mac.agent_to_sign_in(Agent { first: if state == "picker-installs" { "install" } else { "signIn" }, models: &[("gpt-6.2-sol", "GPT-6.2-Sol"), ("gpt-6.2-astra", "GPT-6.2-Astra"), ("gpt-6-luna", "GPT-6-Luna")], ..CODEX });
            mac.agent_to_sign_in(OPENROUTER);
        }
        "nobody" | "picker-nobody" => {
            stands(&[], &[]);
            mac.agents_to_sign_in(&[]);
        }
        "new-elsewhere" => {
            let devbox = mac.peer_box(DEVBOX).expect("devbox");
            devbox.settings(|settings| settings.agents_stand(&[], &["codex-cli"]));
            devbox.agents_to_sign_in(&[CODEX]);
        }
        state if state.starts_with("computer") => {
            let devbox = mac.peer_box(DEVBOX).expect("devbox");
            devbox.set_computer(|computer| computer.idle = Some(kuvo_protocol::settings_pages::computer::NoAgent::SignedOut));
            devbox.settings(|settings| settings.accounts_are(&[], &["claude-code", "codex-cli"]));
            devbox.used_elsewhere((state != "computer-unknown").then_some(&[("claude-code", true), ("codex-cli", true)][..]));
        }
        _ => {}
    }
}

/// `state`, gone through until its moment.
fn plays(play: &mut Play, state: &str) -> anyhow::Result<()> {
    match state {
        "chat" | "chat-waits" | "chat-named" | "chat-again" | "chat-small" | "stopped-turn" => play.chat().map(drop),
        "chat-browser" | "chat-code" | "chat-key" | "chat-installing" | "chat-failed" | "chat-put-away" => {
            let composer = play.chat()?;
            play.signs_in(&composer)?;
            match state {
                "chat-failed" => {
                    play.mac.end_sign_ins(Ending::Expired, None);
                    play.goes_on(3.)
                }
                "chat-put-away" => {
                    play.cx.update_window(play.window.into(), |_, window, cx| window.dispatch_keystroke(gpui::Keystroke::parse("escape").expect("a key"), cx))?;
                    play.goes_on(0.5)
                }
                _ => Ok(()),
            }
        }
        "new-bot" | "nobody" => play.new_bot().map(drop),
        "new-session" => {
            play.with(|app, window, cx| app.new_session(None, window, cx))?;
            play.goes_on(0.4)
        }
        "new-elsewhere" => {
            let composer = play.new_bot()?;
            composer.update(play.cx, |composer, cx| composer.pick_computer(Some(DEVBOX.into()), cx));
            play.goes_on(0.4)
        }
        state if state.starts_with("picker") => {
            let composer = play.new_bot()?;
            if state == "picker-elsewhere" {
                composer.update(play.cx, |composer, cx| composer.pick_computer(Some(DEVBOX.into()), cx));
                play.goes_on(0.4)?;
            }
            let picker = play.window.update(play.cx, |_, window, cx| composer.update(cx, |composer, cx| composer.open_model_picker(window, cx)))?.expect("the picker");
            play.goes_on(0.5)?;
            let shows = match state {
                "picker-account" | "picker-accounts" => Some("claude"),
                "picker" | "picker-pointed" | "picker-search" | "picker-none" | "picker-nobody" => None,
                "picker-code" => Some("openrouter"),
                _ => Some("codex"),
            };
            if let Some(rail) = shows {
                picker.update(play.cx, |picker, cx| picker.show_rail(rail, cx));
                play.goes_on(0.3)?;
            }
            let line = picker.read_with(play.cx, |picker, _| picker.sign_in_shown());
            match state {
                "picker-browser" | "picker-code" | "picker-signed-in" | "picker-failed" => {
                    line.expect("its line").update(play.cx, |line, cx| line.sign_in(cx));
                    play.goes_on(0.8)?;
                }
                "picker-accounts" | "picker-account" => {
                    play.window.update(play.cx, |_, window, cx| picker.update(cx, |picker, cx| picker.open_accounts(window, cx)))?;
                    play.goes_on(0.3)?;
                }
                "picker-pointed" => {
                    play.cx.update(|cx| cx.set_global(kuvo::shot_points::ShotPoints::default()));
                    play.cx.update_window(play.window.into(), |_, window, _| window.refresh())?;
                    play.cx.run_until_parked();
                    let at = play.cx.update(|cx| cx.global::<kuvo::shot_points::ShotPoints>().0.borrow().get("model-rail-codex").copied()).expect("its mark").center();
                    play.cx.update(|cx| drop(cx.remove_global::<kuvo::shot_points::ShotPoints>()));
                    for x in [0., 1.] {
                        let position = at + gpui::point(px(x), px(0.));
                        play.cx.update_window(play.window.into(), |_, window, cx| super::mouse(window, cx, gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent { position, ..Default::default() })))?;
                        play.goes_on(0.4)?;
                    }
                }
                "picker-search" => {
                    picker.update(play.cx, |picker, cx| picker.type_search("gpt", cx));
                    play.goes_on(0.4)?;
                }
                _ => {}
            }
            match state {
                "picker-signed-in" => play.mac.end_sign_ins(Ending::Complete, None),
                "picker-failed" => play.mac.end_sign_ins(Ending::Expired, None),
                "picker-account" => {
                    for key in ["down", "enter"] {
                        play.cx.update_window(play.window.into(), |_, window, cx| window.dispatch_keystroke(gpui::Keystroke::parse(key).expect("a key"), cx))?;
                    }
                }
                _ => return play.goes_on(0.3),
            }
            play.goes_on(3.)
        }
        "move" => {
            play.with(|app, window, cx| {
                app.show_area(Area::Bots, window, cx);
                app.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()).expect("Bots").update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
                let target = MoveTarget::new(MoveKind::Bot, "bot_mira");
                let place = app.client().move_places(&target).expect("where it can go").places.remove(0);
                app.moves().update(cx, |view, cx| view.ask(target, place, None, window, cx));
            })?;
            play.goes_on(0.4)
        }
        "another-plan" => {
            play.chat()?;
            play.plans(PlansAsked { goes_on: Some(CHAT.into()), ..Default::default() })
        }
        "add-account" => play.plans(PlansAsked { adds: true, ..Default::default() }),
        "computer" | "computer-unknown" => play.computer(None),
        "computer-browser" => play.computer(Some("agent-codex-cli")),
        "computer-code" => play.computer(Some("agent-claude-code")),
        "computer-ready" => {
            play.computer(Some("agent-codex-cli"))?;
            play.mac.peer_box(DEVBOX).expect("devbox").end_sign_ins(Ending::Complete, None);
            play.goes_on(3.)
        }
        other => anyhow::bail!("no way to {other}"),
    }
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for picture in PICTURES {
        let slug = format!("sign-in-waits-{picture}");
        if !only.is_empty() && !only.iter().any(|only| *only == slug || only == "sign-in-waits") {
            continue;
        }
        let room = if picture.ends_with("-small") { (720., 480.) } else { (1240., 820.) };
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| {
                yours::init(None, cx);
                Theme::set_appearance(appearance, cx);
            });
            let mac = StandIn::at(Replies::Never, NOW);
            mac.share_setup_lists();
            prepares(&mac, picture);
            let client = BoxClient::new(mac.clone());
            let window = cx.open_window(size(px(room.0), px(room.1)), |window, cx| {
                cx.new(|cx| {
                    let mut app = Workspace::new(client, false, window, cx);
                    app.set_now(NOW, cx);
                    app.read_at_once(cx);
                    app
                })
            })?;
            let mut play = Play { cx: &mut *cx, window, mac };
            play.cx.run_until_parked();
            plays(&mut play, picture)?;
            let image = cx.capture_screenshot(window.into())?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window.into(), |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    cx.update(|cx| yours::init(None, cx));
    Ok(())
}
