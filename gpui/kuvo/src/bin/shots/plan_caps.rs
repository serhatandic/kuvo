//! The caps Kuvo holds turns at (#5768), as the app draws them from what a box says: Settings ›
//! Usage's typed rows (`caps-settings`), a bot's own on its Activity card (`caps-card-*`), and its
//! conversation waiting at one over what waits, with Send Now on each message and Send All Now
//! (`caps-waiting-*`); and the waiting line in each of its states on one sheet
//! (`screens-caps-waiting-states-<appearance>.png`). Every word is the box's.

use std::rc::Rc;

use gpui::{AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement, Pixels, Render, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo::stand_in::StandIn;
use kuvo::stand_in::settings::Caps;
use kuvo::{Workspace, area::Area};
use kuvo_box::queue::{Action, LimitSaid};
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, Raised as _, StyledType as _, TypeSize, text_field::TextField, theme::space};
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
    Action { id: "resume".into(), title: "Send All Now".into(), tooltip: Some("Send the waiting messages now, one after another".into()) }
}

// MARK: Whole windows

/// The stand-in as the scene needs it: the Usage page's caps; Settings' 80% of the week with Mira's
/// own 65% (`-card`) or 80% (`-waiting`), or following Settings (`-follows`), or read off the main computer
/// (`-elsewhere`); and Mira held at its cap with three messages waiting (`-waiting*`).
pub fn stand_in(stand_in: &StandIn, slug: &str, now: f64) {
    stand_in.set_usage_groups(usage_groups());
    let mut caps = Caps::new((None, Some(80)));
    if !slug.ends_with("-follows") {
        caps.conversations.insert("bot_mira".into(), (None, Some(if slug.starts_with("caps-waiting") { 80 } else { 65 })));
    }
    if slug.ends_with("-elsewhere") {
        caps.why_not = Some("Change your setup’s usage settings on its main computer.".into());
    }
    stand_in.set_caps(Some(caps));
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

/// Mira's conversation with its Activity card open: Pause At under Context.
pub fn card(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
    if workspace.activity().is_none() {
        workspace.toggle_activity(cx);
    }
}

/// Mira's conversation with its Activity card open, the compact layout to approve drawn in Pause
/// At's place, in the state `compact` names.
pub fn card_compact(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let state = compact_states().swap_remove(1);
    let fields = compact_fields(&state, cx);
    cx.set_global(kuvo::plan_caps::Preview(Rc::new(move |cx| compact(&state, &fields, cx))));
    card(workspace, window, cx);
}

/// The preview's hook put away, so the next screens draw the app's own.
pub fn forget(cx: &mut App) {
    if cx.has_global::<kuvo::plan_caps::Preview>() {
        cx.remove_global::<kuvo::plan_caps::Preview>();
    }
}

// MARK: The compact card, to approve

/// One window as the compact card draws it: how much of the plan is used, its cap (its own, or
/// Settings' where none), and a stricter one that applies instead, where one does.
#[derive(Clone)]
pub struct Win {
    pub title: &'static str,
    pub used: f32,
    pub own: Option<u8>,
    pub settings: Option<u8>,
    pub stricter: Option<u8>,
}

impl Win {
    /// Where it pauses: the stricter cap, else its own (0: off), else Settings'.
    fn pauses_at(&self) -> Option<u8> {
        self.stricter.or(match self.own { Some(0) => None, Some(p) => Some(p), None => self.settings })
    }
}

#[derive(Clone)]
pub struct Compact {
    pub name: &'static str,
    pub windows: [Win; 2],
    /// The one line under the rows, where there's something to say: a stricter cap, or why it
    /// can't be changed here.
    pub line: Option<&'static str>,
    pub warns: bool,
    pub read_only: bool,
}

fn compact_states() -> Vec<Compact> {
    let five = Win { title: "5 hours", used: 0.22, own: None, settings: None, stricter: None };
    let week = Win { title: "Week", used: 0.64, own: None, settings: Some(80), stricter: None };
    vec![
        Compact { name: "Follows Settings", windows: [five.clone(), week.clone()], line: None, warns: false, read_only: false },
        Compact { name: "Its own 65% of the week", windows: [five.clone(), Win { own: Some(65), ..week.clone() }], line: None, warns: false, read_only: false },
        Compact { name: "A stricter cap applies", windows: [five.clone(), Win { own: Some(90), stricter: Some(70), ..week.clone() }],
            line: Some("Claude Code · Max pauses every conversation at 70% of the week."), warns: true, read_only: false },
        Compact { name: "Off the main computer", windows: [five, Win { own: Some(65), ..week }],
            line: Some("Change caps on studio-mini, your main computer."), warns: false, read_only: true },
    ]
}

fn compact_fields(state: &Compact, cx: &mut App) -> [Entity<TextField>; 2] {
    state.windows.clone().map(|w| {
        let text = match w.own { Some(0) => "Off".to_owned(), Some(p) => p.to_string(), None => String::new() };
        let placeholder = match w.settings { Some(p) => format!("{p}%"), None => "Off".to_owned() };
        cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame().placeholder(placeholder);
            field.set_text(text, cx);
            field
        })
    })
}

/// "Pause At", then one row a window: its name, the plan's meter with a mark where it pauses, and
/// the share typed (empty shows Settings' faintly). Under them only what's needed: Follow
/// Settings where one is its own, a stricter cap that applies, or why it can't change here.
pub fn compact(state: &Compact, fields: &[Entity<TextField>; 2], cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let rows = state.windows.iter().zip(fields).map(|(w, field)| {
        let at = w.pauses_at();
        let near = at.is_some_and(|p| w.used * 100. >= f32::from(p) - 10.);
        let tint = if w.stricter.is_some() || near { c.warning } else { c.text_muted };
        let meter = kuvo_ui::Meter::new(w.used.max(0.015)).thin().color(tint).tick(at.map(|p| f32::from(p) / 100.), if w.stricter.is_some() || near { c.warning } else { c.border_strong });
        let typed = w.own.is_some_and(|p| p > 0);
        let end: AnyElement = if state.read_only {
            div().w(px(64.)).text_ui(TypeSize::Caption).text_color(c.text_muted).child(match w.own { Some(0) => "Off".to_owned(), Some(p) => format!("{p}%"), None => w.settings.map_or("Off".into(), |p| format!("{p}%")) }).into_any_element()
        } else {
            div().w(px(64.)).flex_none().child(kuvo_ui::TextInput::new(field).min_height(px(26.)).when(typed, |input| input.unit("%"))).into_any_element()
        };
        div()
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().w(px(52.)).flex_none().text_ui(TypeSize::Caption).text_color(c.text_muted).child(w.title))
            .child(div().flex_1().min_w_0().child(meter))
            .child(end)
    });
    let own = state.windows.iter().any(|w| w.own.is_some());
    let follow = (own && !state.read_only).then(|| div().flex().justify_end().child(Button::new("caps-follow", "Follow Settings").size(ButtonSize::Small).ghost()));
    let line = state.line.map(|words| div().text_ui(TypeSize::Caption).text_color(if state.warns { c.warning_text } else { c.text_faint }).child(words));
    div()
        .px(space::S2)
        .pb(space::S1)
        .flex()
        .flex_col()
        .gap(space::S1)
        .child(div().h(px(24.)).flex().items_center().child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Pause At")))
        .children(rows)
        .children(line)
        .children(follow)
        .into_any_element()
}

pub struct CompactSheet {
    states: Vec<(Compact, [Entity<TextField>; 2])>,
}

impl CompactSheet {
    fn new(cx: &mut Context<Self>) -> Self {
        Self { states: compact_states().into_iter().map(|state| { let fields = compact_fields(&state, cx); (state, fields) }).collect() }
    }
}

impl Render for CompactSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let cells = self.states.iter().map(|(state, fields)| {
            div()
                .w(px(364.))
                .flex()
                .flex_col()
                .gap(space::S2)
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(state.name))
                .child(div().w(px(340.)).p(px(6.)).popover_surface(cx).child(compact(state, fields, cx)))
        });
        div()
            .size_full()
            .bg(c.background)
            .font_family(kuvo_ui::theme::UI_FONT)
            .p(space::S8)
            .flex()
            .flex_col()
            .gap(space::S6)
            .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child("Pause At, compact: one row a window"))
            .child(div().flex().flex_wrap().items_start().gap(space::S6).children(cells))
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
                .child(div().w(WAIT).p(px(6.)).popover_surface(cx).child(header.clone()))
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

/// The waiting line's states and the compact card's in light and dark,
/// `screens-caps-<waiting|card-compact>-states-<appearance>.png`.
pub fn shots(cx: &mut gpui::HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    cx.update(forget);
    sheet(cx, only, out, "caps-waiting-states", gpui::size(px(1520.), px(720.)), Sheet::new)?;
    sheet(cx, only, out, "caps-card-compact-states", gpui::size(px(1600.), px(420.)), CompactSheet::new)
}

fn sheet<V: Render>(cx: &mut gpui::HeadlessAppContext, only: &[String], out: &std::path::Path, slug: &str, size: gpui::Size<Pixels>, view: fn(&mut Context<V>) -> V) -> anyhow::Result<()> {
    use kuvo_ui::{Appearance, Theme};
    if !only.is_empty() && !only.iter().any(|only| only == slug || only == "caps") {
        return Ok(());
    }
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|cx| Theme::set_appearance(appearance, cx));
        let window = cx.open_window(size, |_, cx| cx.new(view))?;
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
