//! Accounts on all your computers, in each state its page can be in: `every-accounts-<state>`,
//! light and dark.

use std::time::Duration;

use gpui::{AppContext as _, HeadlessAppContext, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, px, size};
use kuvo::Workspace;
use kuvo::settings::SettingsView;
use kuvo::stand_in::settings::every_account::{How, Own};
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

/// A state: its window, and what's pressed in it, in order.
struct Shot {
    state: &'static str,
    size: (f32, f32),
    presses: &'static [(f32, f32)],
}

const fn shot(state: &'static str) -> Shot {
    Shot { state, size: (1280., 900.), presses: &[] }
}

/// "Add Account…", and in "signed-out" the first account's "Sign In…" and the second's "…".
const ADD: (f32, f32) = (1093., 92.);
const SIGN_IN: (f32, f32) = (1082., 231.);
/// What's in the first's menu.
const CODEX_ITEM: (f32, f32) = (911., 160.);
const GROK_BUILD_ITEM: (f32, f32) = (923., 287.);
/// In "menu" the second account's "…", and what's in its menu.
const MENU: (f32, f32) = (1107., 252.);
const SIGN_IN_ON_DEVBOX: (f32, f32) = (933., 316.);
const RENAME: (f32, f32) = (941., 385.);
const SIGN_OUT: (f32, f32) = (942., 424.);

const SHOTS: &[Shot] = &[
    shot("well"),
    shot("signed-out"),
    Shot { size: (900., 900.), ..shot("signed-out-narrow") },
    shot("two-signed-out"),
    shot("needs-elsewhere"),
    shot("checking"),
    shot("never-told"),
    shot("away"),
    shot("away-signed-out"),
    shot("away-unknown"),
    shot("older"),
    shot("unread"),
    shot("agents-down"),
    shot("reading"),
    shot("cant-be-read"),
    Shot { size: (1280., 1400.), ..shot("five") },
    Shot { size: (900., 1400.), ..shot("five-narrow") },
    Shot { size: (1280., 1400.), ..shot("five-long") },
    Shot { size: (900., 1400.), ..shot("five-long-narrow") },
    shot("one"),
    shot("one-signed-out"),
    shot("first"),
    shot("first-nothing"),
    shot("none"),
    shot("many"),
    Shot { presses: &[ADD], ..shot("add") },
    Shot { presses: &[ADD], ..shot("add-first") },
    Shot { presses: &[SIGN_IN], ..shot("sign-in") },
    Shot { presses: &[MENU], ..shot("menu") },
    Shot { presses: &[MENU, SIGN_IN_ON_DEVBOX], ..shot("menu-sign-in") },
    Shot { presses: &[MENU, RENAME], ..shot("menu-rename") },
    Shot { presses: &[MENU, SIGN_OUT], ..shot("menu-sign-out") },
    Shot { presses: &[ADD, CODEX_ITEM], ..shot("add-where") },
    Shot { presses: &[ADD, GROK_BUILD_ITEM], ..shot("add-installs") },
    shot("installing"),
];

const SAM: Own = Own { agent: "claude-code", label: None, who: "sam@example.com", plan: Some("Max"), ended: false };
const WORK: Own = Own { agent: "claude-code", label: Some("Work"), who: "sam@studio.example", plan: Some("Team"), ended: false };
const CODEX: Own = Own { agent: "codex-cli", label: None, who: "sam@example.com", plan: Some("Plus"), ended: false };

/// Five computers, one of them away and never heard, with twelve accounts between them; `long`: with
/// names as long as people have.
fn five(long: bool) -> StandIn {
    let mac = StandIn::at(Replies::Never, super::NOW);
    let (devbox, studio) = if long { ("DESKTOP-7Q2M4KFJ1", "Samanthas-MacBook-Pro.local") } else { ("devbox", "studio-mini") };
    mac.tell_accounts(&[("key_devbox", devbox), ("key_studio", studio), ("key_lab", "lab"), ("key_travel", "travel-laptop")]);
    let [devbox, studio, lab] = ["key_devbox", "key_studio", "key_lab"].map(|key| mac.peer_box(key).expect("a computer"));
    let grok = |who| Own { agent: "cursor", who, plan: Some("Plus"), ..SAM };
    let work = Own { label: Some(if long { "The customer in Rotterdam" } else { "Studio" }), who: if long { "samantha.van.der.meulen@studio.example" } else { WORK.who }, ..WORK };
    let key = if long { "Shared with the whole team until March" } else { "Personal" };
    let go = ("opencode-go", "OpenCode Go", "key", &["OpenCode Go"][..]);
    mac.settings(|settings| {
        settings.accounts_are(&[SAM, work, CODEX, grok("Default account")], &["opencode-agent"]);
        settings.providers_are(&[("anthropic", "Anthropic", "key", &["API key"]), ("github-copilot", "GitHub Copilot", "oauth", &["sam-codes"]), ("opencode", "OpenCode", "key", &["API key", "API key"]), go]);
    });
    devbox.settings(|settings| {
        settings.accounts_are(&[Own { ended: true, ..SAM }, CODEX], &["opencode-agent"]);
        settings.providers_are(&[("opencode", "OpenCode", if long { "key" } else { "oauth" }, &[key]), go]);
    });
    studio.settings(|settings| {
        settings.accounts_are(&[SAM, work, CODEX], &["opencode-agent"]);
        settings.providers_are(&[("google", "Google", "oauth", &["OAuth"]), ("openai", "OpenAI", "ended", &["OAuth"]), go]);
    });
    lab.settings(|settings| {
        settings.accounts_are(&[SAM, CODEX, grok(SAM.who)], &["opencode-agent"]);
        settings.providers_are(&[("github-copilot", "GitHub Copilot", "oauth", &["sam-codes"]), ("a-provider-of-ones-own", "Lab Gateway", "key", &["API key"])]);
    });
    mac.accounts_stand("key_travel", How::Away(None));
    mac.accounts_never_told("key_travel");
    mac
}

/// This Mac, devbox and studio-mini as `state` has them.
fn computers(state: &str) -> StandIn {
    if state.starts_with("five") {
        return five(state.contains("long"));
    }
    let mac = StandIn::at(Replies::Never, super::NOW);
    let others: &[(&str, &str)] = if state.starts_with("one") || state.starts_with("first") || state == "add-first" { &[] } else { &[("key_devbox", "devbox"), ("key_studio", "studio-mini")] };
    mac.tell_accounts(others);
    let devbox = mac.peer_box("key_devbox").expect("devbox");
    let studio = mac.peer_box("key_studio");
    let all: Vec<&StandIn> = [Some(&mac), Some(&devbox), studio.as_ref()].into_iter().flatten().collect();
    for each in &all {
        each.settings(|settings| {
            settings.accounts_are(&[SAM, CODEX], &["antigravity", "opencode-agent"]);
            settings.provider_key("openrouter", "Team key");
        });
    }
    match state {
        "signed-out" | "signed-out-narrow" | "away-signed-out" | "needs-elsewhere" | "add" | "add-where" | "add-installs" | "installing" | "sign-in" => {
            mac.settings(|settings| {
                settings.accounts_are(&[SAM, WORK, CODEX], &["antigravity", "opencode-agent"]);
                settings.provider_key("openrouter", "Team key");
            });
            devbox.settings(|settings| settings.accounts_are(&[Own { ended: true, ..SAM }, CODEX], &["opencode-agent"]));
        }
        "menu" | "menu-sign-in" | "menu-rename" | "menu-sign-out" => mac.settings(|settings| {
            settings.accounts_are(&[SAM, WORK, CODEX], &["antigravity", "opencode-agent"]);
            settings.provider_key("openrouter", "Team key");
        }),
        "two-signed-out" => for each in [Some(&devbox), studio.as_ref()].into_iter().flatten() {
            each.settings(|settings| settings.accounts_are(&[Own { ended: true, ..SAM }, CODEX], &[]));
        },
        "one-signed-out" => mac.settings(|settings| settings.accounts_are(&[Own { ended: true, ..SAM }, CODEX], &[])),
        "many" => {
            let labels = ["Work", "Shop", "Research", "A customer whose name is rather long", "Evenings"];
            let added: Vec<Own> = labels.iter().map(|label| Own { label: Some(label), who: "sam@studio.example", ..SAM }).collect();
            let list: Vec<Own> = [SAM].into_iter().chain(added).chain([CODEX, Own { agent: "antigravity", plan: None, ..SAM }, Own { agent: "cursor", plan: Some("Pro"), ..SAM }]).collect();
            mac.settings(|settings| {
                settings.accounts_are(&list, &["opencode-agent"]);
                settings.provider_key("openrouter", "Team key");
                settings.provider_key("deepseek", "");
            });
        }
        "unread" => devbox.settings(|settings| settings.providers_reading = Some(json!({ "message": "OpenCode didn’t answer.", "reason": "providersFailed" }))),
        "agents-down" => mac.settings(|settings| settings.agents_away = Some(json!({ "message": "The coding agents keep stopping. Kuvo tries again in about 5 minutes.", "reason": "agentsDown", "action": { "label": "Try Again", "route": "kuvo/agents/start" } }))),
        "first" | "add-first" => mac.settings(|settings| settings.accounts_are(&[CODEX], &["claude-code"])),
        "first-nothing" => mac.settings(|settings| settings.nothing_installed()),
        "none" => for each in &all {
            each.settings(|settings| settings.nothing_installed());
        },
        _ => {}
    }
    match state {
        "checking" => mac.accounts_stand("key_devbox", How::Checking),
        "never-told" => {
            mac.accounts_stand("key_devbox", How::Checking);
            mac.accounts_never_told("key_devbox");
        }
        "away" | "away-signed-out" => mac.accounts_stand("key_devbox", How::Away(Some("at 14:05".into()))),
        "away-unknown" => {
            mac.accounts_stand("key_devbox", How::Away(None));
            mac.accounts_never_told("key_devbox");
        }
        "older" => {
            mac.accounts_stand("key_studio", How::Older);
            mac.accounts_never_told("key_studio");
        }
        "cant-be-read" => mac.settings_readable(false),
        _ => {}
    }
    mac
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for Shot { state, size, presses } in SHOTS {
        let place = if *state == "needs-elsewhere" { "yours/general" } else { "yours/accounts" };
        take(cx, only, out, &Page { slug: format!("every-accounts-{state}"), size: *size, presses, place, reading: *state == "reading", told: (*state == "installing").then_some(|settings, cx| settings.draw_busy("add-account", "Installing Grok Build…", cx)) }, &|_| computers(state))?;
    }
    Ok(())
}

/// A page of Settings as a picture is taken of it.
pub struct Page<'a> {
    pub slug: String,
    pub size: (f32, f32),
    /// What's pressed in it, in order.
    pub presses: &'a [(f32, f32)],
    pub place: &'a str,
    /// It's still being read: asked on a thread of its own, as the app does, and not heard from yet.
    pub reading: bool,
    /// What the page is told that no computer says.
    pub told: Option<fn(&mut SettingsView, &mut gpui::Context<SettingsView>)>,
}

/// Its pictures, light and dark, of a window over the computer `made`.
pub fn take(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path, page: &Page, made: &dyn Fn(&mut gpui::App) -> StandIn) -> anyhow::Result<()> {
    let Page { slug, size: (width, height), presses, place, reading, told } = page;
    let reading = *reading;
    if !only.is_empty() && !only.contains(slug) {
        return Ok(());
    }
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|cx| Theme::set_appearance(appearance, cx));
        let mac = cx.update(|cx| made(cx));
        // (Every real computer lists it.)
        mac.show_vault();
        let client = BoxClient::new(mac);
        let window = cx.open_window(size(px(*width), px(*height)), |window, cx| cx.new(|cx| Workspace::new(client, reading, window, cx)))?;
        let with = |cx: &mut HeadlessAppContext, does: &mut dyn FnMut(&mut Workspace, &mut gpui::Window, &mut gpui::Context<Workspace>)| -> anyhow::Result<()> {
            cx.update_window(window.into(), |root, window, cx| root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| does(workspace, window, cx)))?;
            Ok(())
        };
        with(cx, &mut |workspace, _, cx| {
            workspace.set_now(super::NOW, cx);
            workspace.read_at_once(cx);
        })?;
        if reading {
            // (The window is up before the topic is opened.)
            for _ in 0..10 {
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        with(cx, &mut |workspace, window, cx| workspace.show_setting(place, window, cx))?;
        if reading {
            // (The words are quiet their first moment, on the wall's clock: drawn past it.)
            cx.update_window(window.into(), |_, window, _| window.refresh())?;
            cx.capture_screenshot(window.into())?;
            std::thread::sleep(Duration::from_millis(400));
        } else {
            cx.run_until_parked();
            for &(x, y) in *presses {
                let position = gpui::point(px(x), px(y));
                // (Where things are is known once they're drawn.)
                cx.update_window(window.into(), |_, window, _| window.refresh())?;
                cx.capture_screenshot(window.into())?;
                cx.update_window(window.into(), |_, window, cx| {
                    super::mouse(window, cx, PlatformInput::MouseDown(MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }));
                    super::mouse(window, cx, PlatformInput::MouseUp(MouseUpEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count: 1 }));
                })?;
                cx.run_until_parked();
            }
            if let Some(told) = told {
                with(cx, &mut |workspace, window, cx| super::settings(workspace, place, window, cx).update(cx, |settings, cx| told(settings, cx)))?;
            }
            for _ in 0..2 {
                cx.advance_clock(Duration::from_secs(1));
                cx.run_until_parked();
            }
            if ["checking", "never-told"].iter().any(|state| slug.ends_with(state)) {
                // (What it's still waiting for is said after a quiet moment too.)
                cx.update_window(window.into(), |_, window, _| window.refresh())?;
                cx.capture_screenshot(window.into())?;
                std::thread::sleep(Duration::from_millis(400));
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
    Ok(())
}
