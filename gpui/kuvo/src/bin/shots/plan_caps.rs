//! The caps Kuvo holds turns at (#5768), as the app draws them from what a box says: Settings ›
//! Usage's typed rows (`caps-settings`), Activity (`caps-card`), and its
//! conversation waiting at one over what waits, with Send Now on each message and Send All Now
//! (`caps-waiting-*`); and the waiting line in each of its states on one sheet
//! (`screens-caps-waiting-states-<appearance>.png`). Every word is the box's.

use gpui::{AppContext as _, Context, IntoElement, ParentElement, Pixels, Render, Styled, Window, div, px};
use kuvo::stand_in::StandIn;
use kuvo::{Workspace, area::Area};
use kuvo_box::queue::{Action, LimitSaid};
use kuvo_ui::{ActiveTheme as _, Raised as _, StyledType as _, TypeSize, theme::space};
use serde_json::{Value, json};

const ACCOUNT: &str = "Claude Code · Max";

// MARK: Settings › Usage

/// A typed cap row as the box sends it (`kuvo_services::usage::caps::rows`).
fn row(id: &str, title: &str, value: Option<u8>, placeholder: &str, line: bool) -> Value {
    let mut row = json!({ "id": id, "title": title, "kind": "text", "unit": { "name": "%", "factor": 1, "decimals": 0, "rounding": "nearest" },
        "value": value.map(|p| p.to_string()).unwrap_or_default(), "placeholder": placeholder, "can": true, "based": 4, "revision": "r1" });
    if line {
        row["line"] = json!("New turns wait once this much of the plan is used.");
    }
    row
}

/// The caps' groups after Notices, as the box sends them (`model_settings::usage`).
fn usage_groups() -> Vec<Value> {
    vec![
        json!({ "id": "pause-caps", "title": "Pause Before a Limit",
            "note": "Work under way finishes; the next turn waits until the limit resets, or until you send it. A bot or session can set its own on its Activity card.",
            "rows": [row("cap-default-session", "5-hour limit", None, "Off", true), row("cap-default-weekly", "Weekly limit", Some(80), "Off", true)] }),
        json!({ "id": "cap-account-claude", "title": "Claude Code · Max — This Mac, studio-mini",
            "note": "For every conversation on this account, whatever its own cap.",
            "rows": [row("cap-account-claude:session", "5-hour limit", None, "None", false), row("cap-account-claude:weekly", "Weekly limit", Some(95), "None", false)] }),
        json!({ "id": "cap-account-codex", "title": "Codex · Pro — This Mac",
            "note": "For every conversation on this account, whatever its own cap.",
            "rows": [row("cap-account-codex:session", "5-hour limit", None, "None", false), row("cap-account-codex:weekly", "Weekly limit", None, "None", false)] }),
        json!({ "id": "cap-accounts-pending", "title": "Account caps", "rows": [{ "id": "cap-accounts-pending-unavailable", "title": "Waiting for limits from your other computers.", "kind": "status", "tone": "warning", "revision": "r1" }] }),
    ]
}

// MARK: Waiting at a cap

fn said(status: &str, countdown: Option<&str>, note: &str) -> LimitSaid {
    LimitSaid { title: "Paused at your cap".into(), account: Some(ACCOUNT.into()), row: status.to_lowercase(), status: status.into(), countdown: countdown.map(Into::into), note: Some(note.into()) }
}

/// Each state of the line over what waits, as the box words it (`kuvo_engine::queue::limit`).
fn waits() -> Vec<(&'static str, LimitSaid)> {
    vec![
        ("Mira’s own cap · reset known", said("Goes on Monday at 09:00", Some("in 3 days"), "80% of the weekly limit is used: Mira’s own cap. Send Now sends a message past it.")),
        ("Settings’ cap · 5-hour limit", said("Goes on at 15:11", Some("in 2 h 18 min"), "90% of the 5-hour limit is used: the cap in Settings. Send Now sends a message past it.")),
        ("The account’s cap", said("Goes on Monday at 09:00", Some("in 3 days"), "70% of the weekly limit is used: the cap for every conversation on Claude Code · Max. Send Now sends a message past it.")),
        ("The cap of the bot that started it", said("Goes on Monday at 09:00", Some("in 3 days"), "80% of the weekly limit is used: Mira’s cap, as Mira started this session on the same plan. Send Now sends a message past it.")),
        ("A session’s own cap", said("Goes on Monday at 09:00", Some("in 3 days"), "50% of the weekly limit is used: this session’s own cap. Send Now sends a message past it.")),
        ("No reset known", said("Waiting for a new usage reading", None, "80% of the weekly limit is used: Mira’s own cap. Claude Code didn’t say when it resets; Kuvo goes on once a reading shows room.")),
        ("The reset due, being checked", said("Checking the reset", None, "80% of the weekly limit is used: Mira’s own cap. Kuvo goes on once a reading shows room.")),
    ]
}

fn send_all() -> Action {
    Action { id: "resume".into(), title: "Send All Now".into(), tooltip: Some("Send the waiting messages now, one after another".into()), stop: None }
}

// MARK: Whole windows

pub fn stand_in(stand_in: &StandIn, slug: &str, now: f64) {
    stand_in.set_usage_groups(usage_groups());
    if slug == "caps-card" {
        stand_in.set_context("ses_mira", json!({"used":246000,"window":1000000,"summarizeAt":250000}));
        stand_in.set_summarize("ses_mira", json!({
            "kind":"text","value":"250","label":"Summarize at","suffix":"k","placeholder":"400k",
            "line":"Summarizes at 250k","can":true,"canFollow":true,"followTitle":"Follow Settings","effective":250000,"maxTokens":967000
        }));
        let session = |id: &str, title: &str, state: &str, provider: &str| json!({
            "session":id, "folder":"/work","title":title,"startedBy":"bot_mira","depth":1,
            "started":now-120000., "state":state,"provider":provider,"tokens":9000
        });
        stand_in.set_bot_work("bot_mira", vec![
            session("ses_signup", "Sandbox views", "working","claude"),
            session("ses_cms", "Join a computer", "working","codex"),
            session("ses_dark", "Dark mode", "failed","codex"),
            session("ses_limit", "Check limits", "finished","claude"),
            session("ses_menu", "Menu spacing", "finished","codex"),
        ]);
        stand_in.set_background("ses_mira", json!({
            "commands":[{"id":"sh_check","command":"cargo check","started":now-30000.}],
            "subagents":[
                {"session":"ses_forms","title":"Check forms","since":now-60000.,"provider":"claude"},
                {"session":"ses_tests","title":"Check tests","since":now-30000.,"provider":"codex"},
                {"session":"ses_logs","title":"Read logs","since":now-20000.,"provider":"cursor"}
            ]
        }), &[]);
        stand_in.set_subagents_done("ses_mira", (0..4).map(|ix| json!({
            "session": format!("ses_done{ix}"), "title":"Review", "started":now-120000., "ended":now-90000., "state":"finished","provider":"claude"
        })).collect());
    }
    if let Some(state) = slug.strip_prefix("caps-waiting") {
        let (_, said) = if state == "-unknown" { waits().swap_remove(5) } else { waits().swap_remove(0) };
        let resets = (state != "-unknown").then_some(now + 3. * 86_400_000.);
        let session = "ses_mira";
        stand_in.pause_queue(session, true);
        stand_in.queue_line(session, said.note.as_deref());
        let mut limit = json!({ "since": now - 420_000., "goesOn": if resets.is_some() { "reset" } else { "check" }, "scope": "plan", "account": ACCOUNT,
            "cap": { "account": ACCOUNT, "window": "Weekly", "percent": 80, "resetsAt": resets, "from": "bot" },
            "said": { "title": said.title, "account": said.account, "row": said.row, "status": said.status, "countdown": said.countdown, "note": said.note } });
        if let Some(resets) = resets {
            limit["resetsAt"] = json!(resets);
        }
        if said.countdown.is_none() {
            limit["said"].as_object_mut().map(|said| said.remove("countdown"));
        }
        stand_in.queue_limit(session, Some(limit));
        let go = send_all();
        stand_in.queue_bar(session, json!({ "running": {}, "idle": { "go": { "id": go.id, "title": go.title, "tooltip": go.tooltip } } }));
        let actions = json!({ "running": { "go": { "id": "now", "title": "Send Now" }, "menu": [{ "id": "now", "title": "Send Now" }, { "id": "remove", "title": "Remove" }] },
            "idle": { "go": { "id": "now", "title": "Send Now", "tooltip": "Send it now" }, "menu": [{ "id": "now", "title": "Send Now" }, { "id": "remove", "title": "Remove" }] } });
        let item = |id: &str, words: &str, from: Option<(&str, &str)>| {
            let mut item = json!({ "id": id, "words": words, "files": [], "from": from.map(|(name, _)| name), "on": "box", "delivery": "queue", "held": false, "shownIn": "composer", "actions": actions });
            if let Some((_, session)) = from {
                item["fromSession"] = json!(session);
            }
            item
        };
        stand_in.set_queue(session, vec![
            item("msg_cap_w1", "Check the blog's old URLs redirect after the move", None),
            item("msg_cap_w2", "Sign-up fix is merged: re-run the form tests on staging.", Some(("Fix the sign-up form", "ses_signup"))),
            item("msg_cap_w3", "Then draft the release note for Friday", None),
        ]);
    }
}

/// Settings › Usage, as the app draws the box's rows.
pub fn settings(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_setting("usage", window, cx);
}

/// Mira's conversation with its Activity card open.
pub fn card(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
    if workspace.activity().is_none() {
        workspace.toggle_activity(cx);
    }
}

/// Mira's conversation held at its cap.
pub fn waiting(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
}

// MARK: The waiting line's states, on one sheet

pub struct Sheet {
    waits: Vec<(&'static str, gpui::Entity<kuvo::limit_header::LimitHeader>)>,
}

impl Sheet {
    fn new(cx: &mut Context<Self>) -> Self {
        let waits = waits().into_iter().map(|(name, said)| {
            let header = cx.new(|cx| {
                let mut header = kuvo::limit_header::LimitHeader::new(std::rc::Rc::new(|_, _| {}));
                header.set(Some(said), Some(send_all()), cx);
                header
            });
            (name, header)
        }).collect();
        Self { waits }
    }
}

const WAIT: Pixels = px(680.);

impl Render for Sheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let cells = self.waits.iter().map(|(name, header)| {
            div()
                .w(WAIT + px(24.))
                .flex()
                .flex_col()
                .gap(space::S2)
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(*name))
                .child(div().w(WAIT).popover_surface(cx).child(header.clone()))
        });
        div()
            .size_full()
            .bg(c.background)
            .font_family(kuvo_ui::theme::UI_FONT)
            .p(space::S8)
            .flex()
            .flex_col()
            .gap(space::S6)
            .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child("Waiting at a cap, over what waits"))
            .child(div().flex().flex_wrap().items_start().gap(space::S6).children(cells))
    }
}

/// The waiting line's states in light and dark, `screens-caps-waiting-states-<appearance>.png`.
pub fn shots(cx: &mut gpui::HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    use kuvo_ui::{Appearance, Theme};
    let slug = "caps-waiting-states";
    if !only.is_empty() && !only.iter().any(|only| only == slug || only == "caps") {
        return Ok(());
    }
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|cx| Theme::set_appearance(appearance, cx));
        let window = cx.open_window(gpui::size(px(1520.), px(720.)), |_, cx| cx.new(Sheet::new))?;
        let any: gpui::AnyWindowHandle = window.into();
        cx.run_until_parked();
        cx.update_window(any, |_, window, _| window.refresh())?;
        cx.run_until_parked();
        let image = cx.capture_screenshot(any)?;
        let name = format!("screens-{slug}-{}.png", appearance.slug());
        image.save(out.join(&name))?;
        println!("{name}: {}x{}", image.width(), image.height());
        cx.update_window(any, |_, window, _| window.remove_window())?;
        cx.run_until_parked();
    }
    Ok(())
}
