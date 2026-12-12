//! Drafts of the caps Kuvo enforces: a conversation's next turn waits once a plan's 5-hour or
//! weekly limit reaches a share the person set. Three places, two options for each:
//!
//! - Settings › Usage: the defaults for every conversation, and a ceiling per account.
//! - A bot's or session's own cap, on its Activity card, under Context.
//! - The conversation waiting at its cap, over what waits, with Send Now on each message and
//!   Send All Now for the lot.
//!
//! A, typed in place: a number with "%" typed where it's set (as the summary limit's field, which
//!   the person asked for over a long list); empty follows Settings, the placeholder saying what
//!   it follows. Waiting, the line the app already draws over what waits says it in the box's
//!   words: no new piece.
//! B, the meter first: where the plan is now and where it stops, as a meter with the cap's mark
//!   beside a short list to pick from; waiting, a notice with the meter at its mark.
//!
//! Both draw only what the box sends (`pauseCaps` rows, `conversationCaps`, a queue's
//! `limit.said`), apart from what it doesn't send yet, named where it's used: which setting the
//! cap came from and how much is used (`limit.cap.from`, `limit.cap.used`); a typed `%` row (A)
//! or a short list (B) in place of the 102 choices; the ceiling that wins in the card's note.
//! Pictures to pick from: nothing here is used by the app.
//!
//! Whole windows (`screens-caps-<a|b>-<settings|card|waiting>-<appearance>.png`) and each option's
//! states on one sheet (`screens-caps-<a|b>-states-<appearance>.png`).

use std::rc::Rc;

use gpui::{AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement, Pixels, Render, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo::stand_in::StandIn;
use kuvo::{Workspace, area::Area};
use kuvo_box::queue::{Action, LimitSaid};
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, Raised as _, StyledType as _, TypeSize, text_field::TextField, theme::space};
use serde_json::{Value, json};

/// Which option.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Draft {
    /// Typed in place.
    A,
    /// The meter first.
    B,
}

impl Draft {
    fn slug(self) -> &'static str {
        match self {
            Draft::A => "a",
            Draft::B => "b",
        }
    }

    pub fn of(slug: &str) -> Self {
        if slug.starts_with("caps-b-") { Draft::B } else { Draft::A }
    }
}

const ACCOUNT: &str = "Claude Code · Max";

// MARK: A conversation's own cap

/// One window of a conversation's cap, as the box says it (`conversationCaps.rows`) and the plan
/// reading beside it.
#[derive(Clone, Copy)]
pub struct Win {
    /// "5 hours", "Week".
    pub title: &'static str,
    /// This conversation's own: none follows Settings, 0 is Off.
    pub own: Option<u8>,
    /// What Settings gives it (none: Off).
    pub default: Option<u8>,
    /// How much of the plan's window is used now, 0 to 1, and when it starts over.
    pub used: f32,
    pub resets: &'static str,
}

impl Win {
    /// The cap in force from these two (the account's ceiling is said apart).
    fn cap(&self) -> Option<u8> {
        match self.own {
            Some(0) => None,
            Some(p) => Some(p),
            None => self.default,
        }
    }
}

/// What the card says of one conversation's caps.
#[derive(Clone)]
pub struct Own {
    pub name: &'static str,
    /// "This bot", "This session".
    pub who: &'static str,
    pub windows: [Win; 2],
    /// The box's note: proposed to name the ceiling that wins where one does.
    pub note: Option<&'static str>,
    /// A ceiling lower than its own (the account's, or a lead's on the same plan).
    pub capped: bool,
    /// Why it can't be changed here (not the main computer).
    pub why_not: Option<&'static str>,
    /// Still being read.
    pub reading: bool,
}

impl Own {
    fn is_own(&self) -> bool {
        self.windows.iter().any(|w| w.own.is_some())
    }
}

/// Mira, following Settings: no 5-hour cap, 80% of the week.
pub fn follows() -> Own {
    Own {
        name: "Follows Settings",
        who: "This bot",
        windows: [
            Win { title: "5 hours", own: None, default: None, used: 0.22, resets: "resets at 15:11" },
            Win { title: "Week", own: None, default: Some(80), used: 0.64, resets: "resets Monday" },
        ],
        note: None,
        capped: false,
        why_not: None,
        reading: false,
    }
}

/// Mira with its own 90% of the 5 hours, its week as Settings.
pub fn own() -> Own {
    Own {
        name: "Its own 5-hour cap · Follow Settings",
        windows: [Win { own: Some(90), ..follows().windows[0] }, follows().windows[1]],
        ..follows()
    }
}

/// Mira off for the week, though Settings says 80%.
pub fn off() -> Own {
    Own {
        name: "Off for this bot · the account still caps it",
        windows: [follows().windows[0], Win { own: Some(0), ..follows().windows[1] }],
        note: Some("Claude Code · Max still pauses at 95% of the week, for every conversation."),
        ..follows()
    }
}

/// A session Mira started on the same plan: Mira's cap is lower than its own.
pub fn led() -> Own {
    Own {
        name: "A session Mira started · Mira’s cap is lower",
        who: "This session",
        windows: [follows().windows[0], Win { own: Some(90), ..follows().windows[1] }],
        note: Some("Mira started this session on the same plan, so it pauses at Mira’s 80% of the week."),
        capped: true,
        ..follows()
    }
}

/// Read on a computer that isn't the main one.
pub fn elsewhere() -> Own {
    Own { name: "Not the main computer", why_not: Some("Change caps on studio-mini, your main computer."), ..own() }
}

/// Being read.
pub fn reading() -> Own {
    Own { name: "Being read (its line shows after a moment)", reading: true, ..follows() }
}

/// The fields for a state, as the card would hold them.
fn fields(own: &Own, cx: &mut App) -> [Entity<TextField>; 2] {
    own.windows.map(|w| {
        let text = match w.own {
            Some(0) => "0".to_owned(),
            Some(p) => p.to_string(),
            None => String::new(),
        };
        let placeholder = match w.default {
            Some(p) => format!("{p}% · Settings"),
            None => "Off · Settings".to_owned(),
        };
        cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame().placeholder(placeholder);
            field.set_text(text, cx);
            field
        })
    })
}

/// The card's section: its quiet title and the plan it's about, then the option's rows.
pub fn card_section(draft: Draft, own: &Own, fields: &[Entity<TextField>; 2], cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let top = div()
        .h(px(24.))
        .flex()
        .items_center()
        .justify_between()
        .gap(space::S1_5)
        .child(div().flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(if draft == Draft::A { "Pause At" } else { "Plan" }))
        .child(div().min_w_0().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(ACCOUNT));
    let body = if own.reading {
        kuvo_ui::LoadingLabel::new("caps-reading", "Reading caps…").compact().into_any_element()
    } else {
        match draft {
            Draft::A => a_card(own, fields, cx),
            Draft::B => b_card(own, cx),
        }
    };
    div().px(space::S2).pb(space::S1).flex().flex_col().gap(space::S1).child(top).child(body).into_any_element()
}

/// The note under the rows: the ceiling that wins in the warning colour, else quiet.
fn note(own: &Own, cx: &App) -> Option<AnyElement> {
    let c = cx.theme().colors.clone();
    let words = own.why_not.or(own.note)?;
    Some(div().text_ui(TypeSize::Caption).text_color(if own.capped { c.warning_text } else { c.text_faint }).child(words).into_any_element())
}

/// Where it comes from, and Follow Settings where it's its own.
fn source(own: &Own, cx: &App) -> Option<AnyElement> {
    let c = cx.theme().colors.clone();
    (own.is_own() && own.why_not.is_none()).then(|| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .text_ui(TypeSize::Caption)
            .text_color(c.text_muted)
            .child(format!("{}’s own", own.who))
            .child(Button::new("caps-follow", "Follow Settings").size(ButtonSize::Small).ghost())
            .into_any_element()
    })
}

// MARK: A

/// "5 hours [ Off · Settings ]", "Week [ 80% · Settings ]": empty follows Settings and the
/// placeholder says what; a number is this conversation's own.
fn a_card(own: &Own, fields: &[Entity<TextField>; 2], cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let rows = own.windows.iter().zip(fields).map(|(w, field)| {
        let typed = w.own.is_some();
        div()
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().w(px(56.)).flex_none().text_ui(TypeSize::Caption).text_color(c.text_muted).child(w.title))
            .child(div().flex_1().min_w_0().child(kuvo_ui::TextInput::new(field).min_height(px(28.)).when(typed, |input| input.unit("%"))))
    });
    div().flex().flex_col().gap(space::S1).children(rows).children(source(own, cx)).children(note(own, cx)).into_any_element()
}

// MARK: B

/// Each window as a meter with the cap's mark, how much is used and when it starts over, and the
/// cap picked from a short list.
fn b_card(own: &Own, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let rows = own.windows.iter().enumerate().map(|(i, w)| {
        let cap = w.cap();
        let near = cap.is_some_and(|p| w.used * 100. >= f32::from(p) - 10.);
        let picked = match (w.own, cap) {
            (Some(0), _) => format!("Off · {}", own.who),
            (Some(p), _) => format!("{p}% · {}", own.who),
            (None, Some(p)) => format!("{p}% · Settings"),
            (None, None) => "Off · Settings".to_owned(),
        };
        let dropdown = kuvo_ui::Dropdown::new(SharedString::from(format!("caps-pick-{i}")), picked).quiet().disabled(own.why_not.is_some());
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_ui(TypeSize::Caption)
                    .child(div().text_color(c.text_muted).child(format!("{} · {}% used", w.title, (w.used * 100.).round())))
                    .child(div().text_color(c.text_faint).child(w.resets)),
            )
            .child(
                kuvo_ui::Meter::new(w.used.max(0.015))
                    .thin()
                    .color(if near { c.warning } else { c.text_muted })
                    .tick(cap.map(|p| f32::from(p) / 100.), if near { c.warning } else { c.border_strong }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_muted)
                    .child("Pauses at")
                    .child(dropdown),
            )
    });
    let follow = (own.is_own() && own.why_not.is_none())
        .then(|| div().flex().justify_end().child(Button::new("caps-follow", "Follow Settings").size(ButtonSize::Small).ghost()));
    div().flex().flex_col().gap(space::S2).children(rows).children(follow).children(note(own, cx)).into_any_element()
}

// MARK: Waiting at a cap

/// A conversation held at its cap, as its box would say it (`limit.said`), and what's drawn beside.
#[derive(Clone)]
pub struct Wait {
    pub name: &'static str,
    pub said: LimitSaid,
    /// B's meter: used and the cap, 0 to 1 (`limit.cap.used`, proposed; `limit.cap.percent`).
    pub used: f32,
    pub cap: f32,
    /// B's headline and its line (from `limit.cap` and its proposed `from`).
    pub headline: &'static str,
    pub line: &'static str,
}

fn said(title: &str, status: &str, countdown: Option<&str>, note: Option<&str>) -> LimitSaid {
    LimitSaid {
        title: title.into(),
        account: Some(ACCOUNT.into()),
        row: status.to_lowercase(),
        status: status.into(),
        countdown: countdown.map(Into::into),
        note: note.map(Into::into),
    }
}

/// The box's words today, for the same moment as `weekly`.
pub fn today() -> Wait {
    Wait {
        name: "The box’s words today",
        said: said("Your usage cap", "Goes on Monday at 09:00", Some("in 3 days"), Some("Paused at your 80% cap for Claude Code · Max’s Weekly limit.")),
        ..weekly()
    }
}

/// Mira's own 80% of the week, its reset known.
pub fn weekly() -> Wait {
    Wait {
        name: "Mira’s own cap · reset known",
        said: said("Paused at your cap", "Goes on Monday at 09:00", Some("in 3 days"), Some("80% of the weekly limit is used: Mira’s own cap. Send Now sends a message past it.")),
        used: 0.8,
        cap: 0.8,
        headline: "Paused at 80% of the week",
        line: "Mira’s own cap · goes on Monday at 09:00, in 3 days",
    }
}

/// The 5-hour window at Settings' 90%.
pub fn session() -> Wait {
    Wait {
        name: "Settings’ cap · 5-hour window",
        said: said("Paused at your cap", "Goes on at 15:11", Some("in 2 h 18 min"), Some("90% of the 5-hour limit is used: the cap in Settings.")),
        used: 0.9,
        cap: 0.9,
        headline: "Paused at 90% of the 5 hours",
        line: "The cap in Settings · goes on at 15:11, in 2 h 18 min",
    }
}

/// The account's ceiling, lower than Mira's own.
pub fn account() -> Wait {
    Wait {
        name: "The account’s ceiling",
        said: said("Paused at your cap", "Goes on Monday at 09:00", Some("in 3 days"), Some("70% of the weekly limit is used: the cap for every conversation on Claude Code · Max.")),
        used: 0.7,
        cap: 0.7,
        headline: "Paused at 70% of the week",
        line: "Every conversation on this account · goes on Monday at 09:00, in 3 days",
    }
}

/// A session Mira started, held at Mira's cap.
pub fn lead() -> Wait {
    Wait {
        name: "A session at its lead’s cap",
        said: said("Paused at your cap", "Goes on Monday at 09:00", Some("in 3 days"), Some("80% of the weekly limit is used: Mira’s cap, as Mira started this session on the same plan.")),
        line: "Mira’s cap, as Mira started it · goes on Monday at 09:00, in 3 days",
        ..weekly()
    }
}

/// No reset known: it waits for a reading showing room, never a made-up countdown.
pub fn unknown() -> Wait {
    Wait {
        name: "Reset not known",
        said: said("Paused at your cap", "Waiting for a new usage reading", None, Some("80% of the weekly limit is used: Mira’s own cap. Claude Code didn’t say when it resets; Kuvo goes on once a reading shows room.")),
        line: "Mira’s own cap · goes on once a reading shows room",
        ..weekly()
    }
}

/// The reset's time has passed and the box is reading again.
pub fn checking() -> Wait {
    Wait {
        name: "Reset due · being checked",
        said: said("Paused at your cap", "Checking the reset", None, Some("The weekly limit was due to reset at 09:00. Kuvo goes on once a reading shows room.")),
        line: "Mira’s own cap · checking the reset",
        ..weekly()
    }
}

fn send_all() -> Action {
    Action { id: "resume".into(), title: "Send All Now".into(), tooltip: Some("Send the waiting messages now, past the cap".into()) }
}

/// B: a notice over what waits: the headline, where the cap came from and how it goes on, the
/// meter at its mark, Send All Now and Change Cap.
pub fn b_wait(wait: &Wait, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let meter = kuvo_ui::Meter::new(wait.used).thin().color(c.warning).tick(Some(wait.cap), c.warning);
    div()
        .px(space::S2)
        .py(space::S1)
        .child(
            kuvo_ui::Notice::inline("caps-waiting", kuvo_ui::Tone::Warning, wait.headline)
                .detail(wait.line)
                .below(div().pt(space::S1).child(meter))
                .trailing(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S1)
                        .child(Button::new("caps-change", "Change Cap").size(ButtonSize::Small).ghost())
                        .child(Button::new("caps-send-all", "Send All Now").size(ButtonSize::Small).ghost().tooltip("Send the waiting messages now, past the cap")),
                ),
        )
        .into_any_element()
}

// MARK: Settings › Usage

fn percent_unit() -> Value {
    json!({ "name": "%", "factor": 1, "decimals": 0, "rounding": "nearest" })
}

/// The caps' groups after Notices, as the box would send them for `draft`.
pub fn usage_groups(draft: Draft) -> Vec<Value> {
    let can = json!(true);
    let based = json!("v4");
    let field = |id: &str, title: &str, value: Option<u8>, placeholder: &str| {
        json!({ "id": id, "title": title, "kind": "text", "unit": percent_unit(), "value": value.map(|p| p.to_string()).unwrap_or_default(),
            "placeholder": placeholder, "line": if id.starts_with("cap-default-") { json!("New turns wait once this much is used.") } else { Value::Null }, "can": can, "based": based, "revision": "r1" })
    };
    let steps = |none: &str| {
        let mut choices = vec![json!({ "id": "0", "title": none })];
        choices.extend([50, 60, 70, 75, 80, 85, 90, 95].map(|p| json!({ "id": p.to_string(), "title": format!("{p}%") })));
        Value::Array(choices)
    };
    let pick = |id: &str, title: &str, value: Option<u8>, none: &str| {
        json!({ "id": id, "title": title, "kind": "choice", "value": value.unwrap_or(0).to_string(), "choices": steps(none),
            "line": if id.starts_with("cap-default-") { json!("New turns wait once this much is used.") } else { Value::Null }, "can": can, "based": based, "revision": "r1" })
    };
    let meter = |id: &str, windows: Value| json!({ "id": id, "title": "Used now", "kind": "meter", "windows": windows, "revision": "r1" });
    let pending = json!({ "id": "cap-accounts-pending", "title": "Account caps", "rows": [{ "id": "cap-accounts-pending-unavailable", "title": "Waiting for limits from studio-mini.", "kind": "status", "tone": "warning", "revision": "r1" }] });
    match draft {
        Draft::A => vec![
            json!({ "id": "pause-caps", "title": "Pause Before a Limit",
                "note": "Work under way finishes; the next turn waits until the limit resets, or until you send it. A bot or session can set its own on its Activity card.",
                "rows": [field("cap-default-session", "5-hour limit", None, "Off"), field("cap-default-weekly", "Weekly limit", Some(80), "Off")] }),
            json!({ "id": "cap-account-claude", "title": "Claude Code · Max — This Mac, studio-mini",
                "note": "For every conversation on this account, whatever its own cap.",
                "rows": [field("cap-account-claude:session", "5-hour limit", None, "None"), field("cap-account-claude:weekly", "Weekly limit", Some(95), "None")] }),
            json!({ "id": "cap-account-codex", "title": "Codex · Pro — This Mac",
                "rows": [field("cap-account-codex:session", "5-hour limit", None, "None"), field("cap-account-codex:weekly", "Weekly limit", None, "None")] }),
            pending,
        ],
        Draft::B => vec![
            json!({ "id": "pause-caps", "title": "Pause Before a Limit",
                "note": "Work under way finishes; the next turn waits until the limit resets, or until you send it. A bot or session can set its own on its Activity card.",
                "rows": [pick("cap-default-session", "5-hour limit", None, "Off"), pick("cap-default-weekly", "Weekly limit", Some(80), "Off")] }),
            json!({ "id": "cap-account-claude", "title": "Claude Code · Max — This Mac, studio-mini",
                "note": "For every conversation on this account, whatever its own cap.",
                "rows": [
                    meter("cap-account-claude:now", json!([
                        { "title": "5 hours", "used": 0.22, "words": "22% used · resets at 15:11" },
                        { "title": "Week", "used": 0.64, "words": "64% used · resets Monday" },
                    ])),
                    pick("cap-account-claude:session", "5-hour limit", None, "No extra cap"),
                    pick("cap-account-claude:weekly", "Weekly limit", Some(95), "No extra cap"),
                ] }),
            json!({ "id": "cap-account-codex", "title": "Codex · Pro — This Mac",
                "rows": [
                    meter("cap-account-codex:now", json!([
                        { "title": "5 hours", "used": 0.08, "words": "8% used · resets at 17:40" },
                        { "title": "Week", "used": 0.31, "words": "31% used · resets Thursday" },
                    ])),
                    pick("cap-account-codex:session", "5-hour limit", None, "No extra cap"),
                    pick("cap-account-codex:weekly", "Weekly limit", None, "No extra cap"),
                ] }),
            pending,
        ],
    }
}

// MARK: Whole windows

/// The stand-in as the scene needs it: the Usage page's caps, and for the waiting scenes Mira's
/// conversation held at its cap with three messages waiting.
pub fn stand_in(stand_in: &StandIn, slug: &str, now: f64) {
    let draft = Draft::of(slug);
    stand_in.set_usage_groups(usage_groups(draft));
    if slug.ends_with("-waiting") {
        let wait = weekly();
        let said = &wait.said;
        let session = "ses_mira";
        stand_in.pause_queue(session, true);
        stand_in.queue_line(session, Some("Paused at your 80% cap for Claude Code · Max’s Weekly limit. It resets at 09:00 on Monday."));
        stand_in.queue_limit(session, Some(json!({ "since": now - 420_000., "resetsAt": now + 3. * 86_400_000., "goesOn": "reset", "scope": "plan", "account": ACCOUNT,
            "cap": { "account": ACCOUNT, "window": "Weekly", "percent": 80, "resetsAt": now + 3. * 86_400_000. },
            "said": { "title": said.title, "account": said.account, "row": said.row, "status": said.status, "countdown": said.countdown, "note": said.note } })));
        stand_in.queue_bar(session, json!({ "running": {}, "idle": { "go": send_all().into_json() } }));
        let actions = json!({ "running": { "go": { "id": "now", "title": "Send Now" }, "menu": [{ "id": "now", "title": "Send Now" }, { "id": "remove", "title": "Remove" }] },
            "idle": { "go": { "id": "now", "title": "Send Now", "tooltip": "Send it now, past the cap" }, "menu": [{ "id": "now", "title": "Send Now" }, { "id": "remove", "title": "Remove" }] } });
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

trait IntoJson {
    fn into_json(self) -> Value;
}

impl IntoJson for Action {
    fn into_json(self) -> Value {
        json!({ "id": self.id, "title": self.title, "tooltip": self.tooltip })
    }
}

/// Settings › Usage, as the app draws the box's rows.
pub fn settings(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_setting("usage", window, cx);
}

/// Mira's conversation with its Activity card open, the caps drawn by `draft` under Context.
pub fn card(draft: Draft, own: Own, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
    let fields = fields(&own, cx);
    cx.set_global(kuvo::work_bars::ActivityDraft(Rc::new(move |cx| card_section(draft, &own, &fields, cx))));
    if workspace.activity().is_none() {
        workspace.toggle_activity(cx);
    }
}

/// Mira's conversation held at its cap; B draws its notice in place of the line over what waits.
pub fn waiting(draft: Draft, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    workspace.show_area(Area::Bots, window, cx);
    workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx);
    if draft == Draft::B {
        let wait = weekly();
        cx.set_global(kuvo::limit_header::LimitDraft(Rc::new(move |cx| b_wait(&wait, cx))));
    }
}

/// The drafts' pieces after their screens, so the next screens draw the app's own.
pub fn forget(cx: &mut App) {
    if cx.has_global::<kuvo::work_bars::ActivityDraft>() {
        cx.remove_global::<kuvo::work_bars::ActivityDraft>();
    }
    if cx.has_global::<kuvo::limit_header::LimitDraft>() {
        cx.remove_global::<kuvo::limit_header::LimitDraft>();
    }
}

// MARK: The states, on one sheet

pub struct Sheet {
    draft: Draft,
    owns: Vec<(Own, [Entity<TextField>; 2])>,
    waits: Vec<(Wait, Entity<kuvo::limit_header::LimitHeader>)>,
}

impl Sheet {
    fn new(draft: Draft, cx: &mut App) -> Self {
        let owns = [follows(), own(), off(), led(), elsewhere(), reading()].into_iter().map(|own| {
            let fields = fields(&own, cx);
            (own, fields)
        }).collect();
        let waits = [today(), weekly(), session(), account(), lead(), unknown(), checking()].into_iter().map(|wait| {
            let said = wait.said.clone();
            let header = cx.new(|cx| {
                let mut header = kuvo::limit_header::LimitHeader::new(Rc::new(|_, _| {}));
                header.set(Some(said), Some(send_all()), cx);
                header
            });
            (wait, header)
        }).collect();
        Self { draft, owns, waits }
    }
}

const CARD: Pixels = px(340.);
const WAIT: Pixels = px(620.);

fn cell(name: &'static str, width: Pixels, body: AnyElement, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    div()
        .w(width + px(24.))
        .flex()
        .flex_col()
        .gap(space::S2)
        .child(div().text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(name))
        .child(div().w(width).p(px(6.)).popover_surface(cx).child(body))
        .into_any_element()
}

impl Render for Sheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let (title, says) = match self.draft {
            Draft::A => ("A · Typed in place", "A bot’s or session’s cap is typed on its Activity card, as in Settings: empty follows Settings and the placeholder says what. Waiting at a cap, the line the app already draws over what waits says why, in the box’s words: the cap, where it came from, when it goes on. Send Now on a message sends it past the cap; Send All Now sends them all."),
            Draft::B => ("B · The meter first", "Each window as a meter with the cap’s mark, how much is used and when it starts over; the cap is picked from a short list. Waiting at a cap, a notice over what waits shows the meter at its mark, where the cap came from and when it goes on, with Send All Now and Change Cap."),
        };
        let draft = self.draft;
        let owns = self.owns.iter().map(|(own, fields)| cell(own.name, CARD, card_section(draft, own, fields, cx), cx));
        let waits = self.waits.iter().map(|(wait, header)| {
            let body = match draft {
                Draft::A => header.clone().into_any_element(),
                Draft::B if wait.name == today().name => header.clone().into_any_element(),
                Draft::B => b_wait(wait, cx),
            };
            cell(wait.name, WAIT, body, cx)
        });
        let heading = |words: &'static str| div().text_ui(TypeSize::Body).medium().text_color(c.text).child(words);
        div()
            .size_full()
            .bg(c.background)
            .font_family(kuvo_ui::theme::UI_FONT)
            .p(space::S8)
            .flex()
            .flex_col()
            .gap(space::S6)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
                    .child(div().max_w(px(1100.)).text_ui(TypeSize::Body).text_color(c.text_muted).child(says)),
            )
            .child(heading("A bot’s or session’s own cap, on its Activity card"))
            .child(div().flex().flex_wrap().items_start().gap(space::S6).children(owns))
            .child(heading("Waiting at a cap, over what waits"))
            .child(div().flex().flex_wrap().items_start().gap(space::S6).children(waits))
    }
}

/// Each option's states in light and dark, `screens-caps-<a|b>-states-<appearance>.png`.
pub fn shots(cx: &mut gpui::HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    use kuvo_ui::{Appearance, Theme};
    // (The whole windows' drafts are put away: the sheets draw the app's own line beside them.)
    cx.update(forget);
    for draft in [Draft::A, Draft::B] {
        let slug = format!("caps-{}-states", draft.slug());
        if !only.is_empty() && !only.iter().any(|only| *only == slug || only == "caps") {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let window = cx.open_window(gpui::size(px(1600.), px(1500.)), |_, cx| cx.new(|cx| Sheet::new(draft, cx)))?;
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
    }
    Ok(())
}
