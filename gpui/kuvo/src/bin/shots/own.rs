//! Settings' pages of this app's own, in each state they can be in: `every-<page>-<state>`, light
//! and dark.

use gpui::{AppContext as _, HeadlessAppContext, px, size};
use kuvo::Workspace;
use kuvo::settings::{SettingsView, ShowShortcuts};
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::yours::{self, Change};
use kuvo_box::BoxClient;
use kuvo_box::notices::NoticeKind;
use kuvo_box::transport::{Request, Transport as _};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

use super::every_account::{Page, take};

const SIZE: (f32, f32) = (1280., 720.);

/// The plan switch as your computers share it.
fn plan(notify: &str, stale: bool, choices: Value) -> Value {
    json!({ "revision": "one", "fields": { "underTenPercent": notify }, "choices": choices, "deleted": false, "owner": "key_studio", "stale": stale })
}

fn notifications(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    const PLAN: (f32, f32) = (1123., 354.);
    let states: [(&str, (f32, f32), &[(f32, f32)]); 10] = [
        ("well", SIZE, &[]),
        ("narrow", (760., 720.), &[]),
        ("off", SIZE, &[]),
        ("refused", SIZE, &[]),
        ("waits", SIZE, &[PLAN]),
        ("last-heard", SIZE, &[]),
        ("both-changed", SIZE, &[]),
        ("older", SIZE, &[]),
        ("cant-be-read", SIZE, &[]),
        ("reading", SIZE, &[]),
    ];
    for (state, size, presses) in states {
        let told: Option<fn(&mut SettingsView, &mut gpui::Context<SettingsView>)> = match state {
            "refused" => Some(|settings, cx| settings.set_notifications_refused(true, cx)),
            _ => None,
        };
        take(cx, only, out, &Page { slug: format!("every-notifications-{state}"), size, presses, place: "yours/notifications", reading: state == "reading", told }, &|cx| {
            yours::init(None, cx);
            if state == "off" {
                for change in [Change::Notify(NoticeKind::Finished, false), Change::Notify(NoticeKind::Bots, false), Change::Sound(false)] {
                    yours::change(change, cx);
                }
            }
            let mac = StandIn::at(Replies::Never, super::NOW);
            let view = match state {
                "off" => Ok(plan("inKuvo", false, json!([]))),
                "last-heard" => Ok(plan("background", true, json!([]))),
                "both-changed" => Ok(plan("inKuvo", false, json!([{ "id": "one", "field": "underTenPercent", "base": "background", "proposed": "background", "accepted": "inKuvo" }]))),
                "older" => Err(400),
                "cant-be-read" => Err(500),
                _ => Ok(plan("background", false, json!([]))),
            };
            mac.plan_notices(view, state == "waits");
            mac
        })?;
    }
    Ok(())
}

fn general(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    // (Where the menus are: the light theme's and the sidebar's.)
    const LIGHT: (f32, f32) = (903., 265.);
    const SIDEBAR: (f32, f32) = (1058., 396.);
    /// The whole page, to its last row.
    const TALL: (f32, f32) = (1280., 1240.);
    let states: [(&str, (f32, f32), &[(f32, f32)]); 13] = [
        ("well", TALL, &[]),
        ("narrow", (760., 720.), &[]),
        ("reading", TALL, &[]),
        ("cant-be-read", TALL, &[]),
        ("sidebar", SIZE, &[SIDEBAR]),
        ("themes", SIZE, &[LIGHT]),
        ("changed", TALL, &[]),
        ("older", TALL, &[]),
        ("no-tray", TALL, &[]),
        ("larger", TALL, &[]),
        ("shortcuts", SIZE, &[]),
        ("shortcuts-found", SIZE, &[]),
        ("shortcuts-none", SIZE, &[]),
    ];
    for (state, size, presses) in states {
        let told: Option<fn(&mut SettingsView, &mut gpui::Context<SettingsView>)> = match state {
            "reading" => None,
            "shortcuts" => Some(|_, cx| cx.emit(ShowShortcuts(String::new()))),
            "shortcuts-found" => Some(|_, cx| cx.emit(ShowShortcuts("model".into()))),
            "shortcuts-none" => Some(|_, cx| cx.emit(ShowShortcuts("zoom".into()))),
            _ => Some(|settings, cx| {
                let editors = [("com.microsoft.VSCode", "Visual Studio Code"), ("dev.zed.Zed", "Zed"), ("com.apple.TextEdit", "TextEdit")];
                settings.set_editors(editors.map(|(id, name)| yours::editors::Editor { id: id.into(), name: name.into() }).to_vec(), cx);
            }),
        };
        take(cx, only, out, &Page { slug: format!("every-general-{state}"), size, presses, place: "yours/general", reading: state == "reading", told }, &|cx| {
            yours::init(None, cx);
            match state {
                "sidebar" => for area in ["queue", "insights"] {
                    yours::change(Change::ShowInSidebar(area.into(), false), cx);
                },
                "larger" => yours::change(Change::TextSize(yours::TextSize::Larger), cx),
                "well" | "narrow" => yours::change(Change::Editor(Some("dev.zed.Zed".into())), cx),
                _ => {}
            }
            let mac = StandIn::at(Replies::Never, super::NOW);
            match state {
                "cant-be-read" => mac.settings_readable(false),
                "changed" => mac.set_everywhere(|said| {
                    said.changed.insert("search-engine".into(), ("studio-mini".into(), "at 21:40".into(), json!("duckduckgo")));
                }),
                "older" => mac.set_everywhere(|said| said.older = vec!["old-mini".into()]),
                "no-tray" => mac.without_tray(),
                _ => {}
            }
            mac
        })?;
    }
    Ok(())
}

fn account(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    const SIGN_OUT: (f32, f32) = (1118., 150.);
    let states: [(&str, (f32, f32), &[(f32, f32)]); 12] = [
        ("signed-out", SIZE, &[]),
        ("signed-out-nothing-sold", SIZE, &[]),
        ("pays-nothing", SIZE, &[]),
        ("pays-nothing-nothing-sold", SIZE, &[]),
        ("pays", SIZE, &[]),
        ("pays-narrow", (760., 720.), &[]),
        ("included", SIZE, &[]),
        ("cancelled", SIZE, &[]),
        ("payment-failed", SIZE, &[]),
        ("cant-be-read", SIZE, &[]),
        ("holder-away", SIZE, &[]),
        ("sign-out", SIZE, &[SIGN_OUT]),
    ];
    for (state, size, presses) in states {
        take(cx, only, out, &Page { slug: format!("every-account-{state}"), size, presses, place: "yours/account", reading: false, told: None }, &|cx| {
            yours::init(None, cx);
            let sandboxes = || vec![Sandbox::new("export-sandbox", "starter", "monthly", "ready", "2027-01-14T00:00:00.000Z")];
            let cloud = match state {
                "signed-out" => Cloud::signed_out(),
                "signed-out-nothing-sold" => Cloud { paused: true, ..Cloud::signed_out() },
                "holder-away" => Cloud { holder_away: true, ..Cloud::signed_out() },
                "pays-nothing" => Cloud::signed_in(Vec::new(), Licence::None),
                "pays-nothing-nothing-sold" => Cloud { paused: true, ..Cloud::signed_in(Vec::new(), Licence::None) },
                "included" => Cloud::signed_in(sandboxes(), Licence::Included),
                "cancelled" => Cloud { cancelled: vec!["sub_licence".into()], ..Cloud::signed_in(sandboxes(), Licence::Own) },
                "payment-failed" => Cloud { licence_due: true, ..Cloud::signed_in(sandboxes(), Licence::Own) },
                "cant-be-read" => Cloud { refuse_billing: true, ..Cloud::signed_in(sandboxes(), Licence::Own) },
                _ => Cloud::signed_in(sandboxes(), Licence::Own),
            };
            let mac = StandIn::at(Replies::Never, super::NOW);
            mac.cloud(cloud);
            mac
        })?;
    }
    Ok(())
}

/// Add a Computer, as far as each of its states: the code, who asks to join, and how that goes.
fn add(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    let states: [(&str, (f32, f32)); 17] = [
        ("code", SIZE),
        ("code-narrow", (760., 720.)),
        ("code-nothing-sold", SIZE),
        ("making", SIZE),
        ("request", SIZE),
        ("request-not-sent", SIZE),
        ("joining", SIZE),
        ("late", SIZE),
        ("not-allowed", SIZE),
        ("offline", SIZE),
        ("failed", SIZE),
        ("cannot", SIZE),
        ("join", SIZE),
        ("join-narrow", (760., 720.)),
        ("join-waiting", SIZE),
        ("join-denied", SIZE),
        ("join-joined", SIZE),
    ];
    for (state, (width, height)) in states {
        let slug = format!("every-add-{state}");
        if !only.is_empty() && !only.contains(&slug) {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let mac = StandIn::at(Replies::Never, super::NOW);
            mac.cloud(Cloud { paused: state == "code-nothing-sold", ..Cloud::signed_in(Vec::new(), Licence::Own) });
            match state {
                "making" | "offline" => mac.relay_away(true),
                "failed" => mac.setup_code_refused(Some("There’s no room on its disk.")),
                "cannot" => mac.cannot_add("Add and remove computers from Studio."),
                "join-waiting" => mac.desktop_join_state("waiting"),
                "join-denied" => mac.desktop_join_state("denied"),
                "join-joined" => mac.desktop_join_state("joined"),
                _ => {}
            }
            let client = BoxClient::new(mac.clone());
            let window = cx.open_window(size(px(width), px(height)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
            let page = cx.update_window(window.into(), |root, window, cx| {
                root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| {
                    workspace.set_now(super::NOW, cx);
                    workspace.read_at_once(cx);
                    workspace.show_in_computers("add", window, cx);
                    super::computers_page(workspace, cx).expect("your computers' page")
                })
            })?;
            cx.run_until_parked();
            cx.update_window(window.into(), |_, _, cx| {
                page.update(cx, |page, cx| {
                    let at = |seconds: f64| super::NOW + seconds * 1000.;
                    match state {
                        "request" | "request-not-sent" | "joining" | "late" | "not-allowed" => {
                            mac.request_setup_approval("office-pc");
                            page.set_now(at(2.), cx);
                            mac.relay_away(state == "request-not-sent");
                            if state != "request" {
                                page.decide_setup(state != "not-allowed", cx);
                            }
                            if state == "late" {
                                page.set_now(at(200.), cx);
                            }
                        }
                        "offline" => [2., 4.].into_iter().for_each(|seconds| page.set_now(at(seconds), cx)),
                        "join" | "join-narrow" => {
                            if let Some(form) = page.join_form().cloned() {
                                form.update(cx, |form, cx| form.show_code("k7qf2m", cx));
                            }
                        }
                        _ => {}
                    }
                });
            })?;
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

thread_local! {
    /// The computer the Sessions pictures are of, for what happens to it while its page is open.
    static MAC: std::cell::RefCell<Option<StandIn>> = const { std::cell::RefCell::new(None) };
}

const WORDS: &str = "Write short commit messages in the present tense, and say why.\nRun only the tests for what you changed.\nAsk before you add a package.";

/// New words for the instructions, typed; saved too once `then` has happened to the computer.
fn typed(settings: &mut SettingsView, then: Option<fn(&StandIn)>, cx: &mut gpui::Context<SettingsView>) {
    if let Some(field) = settings.field("row-instructions").cloned() {
        field.update(cx, |field, cx| field.set_text(&format!("{WORDS}\nNever push."), cx));
    }
    let Some(then) = then else { return cx.notify() };
    let mac = MAC.with(|mac| mac.borrow().clone()).expect("its computer");
    let page = BoxClient::new(mac.clone()).settings_page("instructions").expect("its instructions");
    let at = kuvo::settings::At::of("instructions", page.row("instructions").expect("their row"));
    then(&mac);
    settings.act(kuvo::settings::Act::Save { at, number: false }, cx);
}

fn instruct(mac: &StandIn, words: &str) {
    let was = BoxClient::new(mac.clone()).settings_page("instructions").ok().and_then(|page| page.row("instructions").map(|row| row.revision.clone()));
    mac.send(&Request { method: "PATCH".into(), path: "kuvo/settings/instructions".into(), headers: Vec::new(), body: Some(json!({ "row": "instructions", "value": words, "was": was })) }).expect("instructions kept");
}

fn sessions(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    const TALL: (f32, f32) = (1280., 1000.);
    let states: [(&str, (f32, f32), &[(f32, f32)]); 19] = [
        ("sessions-well", TALL, &[]),
        ("sessions-narrow", (760., 1000.), &[]),
        ("sessions-first", TALL, &[]),
        ("sessions-reading", TALL, &[]),
        ("sessions-cant-be-read", TALL, &[]),
        ("sessions-unread", TALL, &[]),
        ("sessions-typing", TALL, &[]),
        ("sessions-not-saved", TALL, &[]),
        ("sessions-changed-meanwhile", TALL, &[]),
        ("sessions-changed-elsewhere", TALL, &[]),
        ("sessions-cant-use-it", TALL, &[]),
        ("sessions-archive-unread", TALL, &[]),
        ("sessions-older", TALL, &[]),
        ("subagents-well", SIZE, &[]),
        ("subagents-narrow", (760., 720.), &[]),
        ("subagents-none", SIZE, &[]),
        ("subagents-unread", SIZE, &[]),
        ("subagents-change", (1280., 860.), &[(777., 300.)]),
        ("subagents-delete", (1280., 860.), &[(777., 300.), (427., 657.)]),
    ];
    for (state, size, presses) in states {
        let told: Option<fn(&mut SettingsView, &mut gpui::Context<SettingsView>)> = match state {
            "sessions-typing" => Some(|settings, cx| typed(settings, None, cx)),
            "sessions-not-saved" => Some(|settings, cx| typed(settings, Some(|mac| mac.set_down(true)), cx)),
            "sessions-changed-meanwhile" => Some(|settings, cx| typed(settings, Some(|mac| instruct(mac, "Answer in Turkish.")), cx)),
            _ => None,
        };
        let place = if state.starts_with("subagents") { "yours/subagents" } else { "yours/agents" };
        take(cx, only, out, &Page { slug: format!("every-{state}"), size, presses, place, reading: state == "sessions-reading", told }, &|_| {
            let mac = StandIn::at(Replies::Never, super::NOW);
            mac.show_agents();
            if !state.ends_with("-first") {
                instruct(&mac, WORDS);
            }
            match state {
                "sessions-first" | "subagents-none" => mac.settings(|settings| {
                    settings.agent_settings.facts.config = json!({});
                    settings.agent_settings.claude.clear();
                }),
                "sessions-cant-be-read" => mac.settings_readable(false),
                "sessions-unread" | "subagents-unread" => mac.settings(|settings| settings.damaged = true),
                "sessions-changed-elsewhere" => mac.set_everywhere(|said| {
                    said.changed.insert("branch-prefix".into(), ("studio-mini".into(), "at 21:40".into(), json!("sam/")));
                }),
                "sessions-cant-use-it" => {
                    mac.set_config_value(&["model"], json!("anthropic/claude-opus-5-5"));
                    mac.set_everywhere(|said| {
                        said.cant.insert("new-model".into(), "devbox isn’t signed in to Claude Code, so Kuvo picks the model there.".into());
                    });
                }
                "sessions-archive-unread" => mac.set_archive_unread(true),
                "sessions-older" => mac.set_everywhere(|said| said.older = vec!["old-mini".into()]),
                _ => {}
            }
            MAC.with(|kept| *kept.borrow_mut() = Some(mac.clone()));
            mac
        })?;
    }
    Ok(())
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    sessions(cx, only, out)?;
    general(cx, only, out)?;
    account(cx, only, out)?;
    add(cx, only, out)?;
    notifications(cx, only, out)
}
