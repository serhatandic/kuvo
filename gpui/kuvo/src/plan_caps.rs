//! A bot's or session's own caps on its Activity card ("Pause At", #5768): the share of its
//! plan's 5-hour and weekly limits at which its box holds the next turn, typed as a percentage.
//! An empty field follows Settings › Usage, its placeholder saying what; a number is its own,
//! with Follow Settings. The box reads what's typed, refuses what isn't a cap in its words, and
//! says what else can pause it sooner. Drawn only from a box that holds turns at caps.

use std::collections::HashMap;

use gpui::{AnyElement, App, AppContext as _, Context, Entity, EntityId, Focusable as _, InteractiveElement as _, IntoElement, ParentElement, Styled, Subscription, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::plan_caps::ConversationCaps;
use kuvo_ui::{ActiveTheme, Button, ButtonSize, StyledType, TypeSize, text_field::{TextField, TextFieldEvent}, theme::space};

use crate::work_bars::WorkBars;

/// What the card knows of its conversation's caps, and the fields they're typed in.
#[derive(Default)]
pub struct CapsState {
    /// As its box last said them; none before, or from a box without caps.
    caps: Option<ConversationCaps>,
    /// Read at least once (or couldn't be): until then it says it's reading.
    heard: bool,
    /// Why the last read or change didn't take, in its box's words.
    failure: Option<String>,
    fields: Vec<CapField>,
    reads: u64,
}

struct CapField {
    /// `session` or `weekly`.
    window: String,
    field: Entity<TextField>,
    _typed: Subscription,
}

impl CapsState {
    /// The caps as last read (tests).
    pub fn caps(&self) -> Option<&ConversationCaps> {
        self.caps.as_ref()
    }

    /// The field `window` is typed in (tests).
    pub fn field(&self, window: &str) -> Option<&Entity<TextField>> {
        self.fields.iter().find(|field| field.window == window).map(|field| &field.field)
    }

    /// Read at least once, or couldn't be.
    pub fn heard(&self) -> bool {
        self.heard
    }

    /// Why the last change didn't take (tests).
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }
}

/// Reads its caps again: as the card shows, and after one changes elsewhere.
pub fn read(bars: &mut WorkBars, cx: &mut Context<WorkBars>) {
    bars.caps.reads += 1;
    let read = bars.caps.reads;
    let (client, owner) = (bars.client().clone(), bars.cap_owner());
    bars.run(cx, move || client.conversation_caps(&owner), move |bars, result, cx| {
        if bars.caps.reads != read {
            return;
        }
        bars.caps.heard = true;
        match result {
            // (A refusal said before this read stays until the next change takes.)
            Ok(caps) => take(bars, caps, cx),
            // (What was read stays; where nothing was, it says why rather than drawing fields.)
            Err(error) => bars.caps.failure = Some(kuvo_box::accounts::said(&error)),
        }
        cx.notify();
    });
}

/// The caps as its box says them now: each field shows what's set (empty: it follows Settings).
fn take(bars: &mut WorkBars, caps: Option<ConversationCaps>, cx: &mut Context<WorkBars>) {
    let Some(caps) = caps else {
        bars.caps.caps = None;
        bars.caps.fields.clear();
        return;
    };
    let read_only = caps.why_not().is_some();
    for row in &caps.rows {
        match bars.caps.fields.iter().find(|field| field.window == row.window) {
            Some(field) => field.field.update(cx, |field, cx| {
                field.set_placeholder(row.placeholder.clone());
                field.set_text(row.value.clone(), cx);
                field.set_read_only(read_only, cx);
            }),
            None => {
                let (value, placeholder) = (row.value.clone(), row.placeholder.clone());
                let field = cx.new(|cx| {
                    let mut field = TextField::new(cx).in_frame().placeholder(placeholder);
                    field.set_text(value, cx);
                    field.set_read_only(read_only, cx);
                    field
                });
                let window = row.window.clone();
                let typed = cx.subscribe(&field, move |bars: &mut WorkBars, _, event: &TextFieldEvent, cx| match event {
                    TextFieldEvent::Submit(_) => save(bars, &window, cx),
                    // Escape puts back what the box has.
                    TextFieldEvent::Cancel => put_back(bars, &window, cx),
                    TextFieldEvent::Changed => {}
                });
                bars.caps.fields.push(CapField { window: row.window.clone(), field, _typed: typed });
            }
        }
    }
    bars.caps.caps = Some(caps);
}

fn put_back(bars: &mut WorkBars, window: &str, cx: &mut Context<WorkBars>) {
    let Some(value) = bars.caps.caps.as_ref().and_then(|caps| caps.rows.iter().find(|row| row.window == window)).map(|row| row.value.clone()) else { return };
    if let Some(field) = bars.caps.field(window).cloned() {
        field.update(cx, |field, cx| field.set_text(value, cx));
    }
}

/// What's typed in `window`'s field, sent where it differs from what's set: the caps as they are
/// then, or the box's refusal with what was typed kept.
pub(crate) fn save(bars: &mut WorkBars, window: &str, cx: &mut Context<WorkBars>) {
    let Some(caps) = bars.caps.caps.clone() else { return };
    let Some(field) = bars.caps.field(window).cloned() else { return };
    let typed = field.read(cx).text().trim().to_owned();
    if caps.why_not().is_some() || caps.rows.iter().any(|row| row.window == window && row.value == typed) {
        return;
    }
    let (client, owner, window, based) = (bars.client().clone(), bars.cap_owner(), window.to_owned(), caps.based.clone());
    bars.run(cx, move || client.type_conversation_cap(&owner, &window, &typed, &based), move |bars, result, cx| {
        changed(bars, result, cx);
    });
}

/// Both windows follow Settings again.
pub(crate) fn follow(bars: &mut WorkBars, cx: &mut Context<WorkBars>) {
    let Some(based) = bars.caps.caps.as_ref().map(|caps| caps.based.clone()) else { return };
    let (client, owner) = (bars.client().clone(), bars.cap_owner());
    bars.run(cx, move || client.follow_settings_caps(&owner, &based), changed);
}

fn changed(bars: &mut WorkBars, result: kuvo_box::Result<ConversationCaps>, cx: &mut Context<WorkBars>) {
    match result {
        Ok(caps) => {
            bars.caps.failure = None;
            take(bars, Some(caps), cx);
        }
        Err(error) => {
            bars.caps.failure = Some(kuvo_box::accounts::said(&error));
            // (Changed elsewhere since it was read: read again, its words kept.)
            if matches!(&error, kuvo_box::Error::Refused(refusal) if refusal.status == 409) {
                let why = bars.caps.failure.clone();
                read(bars, cx);
                bars.caps.failure = why;
            }
        }
    }
    cx.notify();
}

/// Hears each field being left, once: what was typed is saved then, as Settings' fields are.
pub(crate) fn hear_blurs(bars: &Entity<WorkBars>, heard: &mut HashMap<EntityId, Subscription>, window: &mut Window, cx: &mut Context<crate::work_bars::ActivityCard>) {
    let fields: Vec<(String, Entity<TextField>)> = bars.read(cx).caps.fields.iter().map(|field| (field.window.clone(), field.field.clone())).collect();
    heard.retain(|id, _| fields.iter().any(|(_, field)| field.entity_id() == *id));
    for (cap_window, field) in fields {
        if heard.contains_key(&field.entity_id()) {
            continue;
        }
        let handle = field.read(cx).focus_handle(cx);
        let bars = bars.downgrade();
        let left = cx.on_blur(&handle, window, move |_, _, cx| {
            bars.update(cx, |bars, cx| save(bars, &cap_window, cx)).ok();
        });
        heard.insert(field.entity_id(), left);
    }
}

/// The section: "Pause At", a field for each window, whose they are with Follow Settings, and
/// what else can pause it. None from a box without caps.
pub(crate) fn section(bars: &WorkBars, on_follow: impl Fn(&mut App) + 'static, cx: &App) -> Option<AnyElement> {
    #[cfg(feature = "shots")]
    if let Some(preview) = cx.try_global::<Preview>() {
        return Some((preview.0)(cx));
    }
    let c = cx.theme().colors.clone();
    let state = &bars.caps;
    if state.heard && state.caps.is_none() && state.failure.is_none() {
        return None;
    }
    let top = div()
        .h(px(24.))
        .flex()
        .items_center()
        .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Pause At"));
    let body: AnyElement = match &state.caps {
        None if !state.heard => kuvo_ui::LoadingLabel::new("activity-caps-reading", "Reading caps…").compact().into_any_element(),
        None => kuvo_ui::Notice::said("activity-caps-unread", kuvo_ui::Tone::Warning, format!("Caps couldn’t be read: {}", state.failure.clone().unwrap_or_default())).into_any_element(),
        Some(caps) => {
            let rows = caps.rows.iter().filter_map(|row| {
                let field = state.field(&row.window)?;
                let number = row.value.parse::<u8>().is_ok();
                Some(
                    div()
                        .debug_selector({
                            let id = format!("activity-cap-{}", row.window);
                            move || id
                        })
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .child(div().w(px(84.)).flex_none().text_ui(TypeSize::Caption).text_color(c.text_muted).child(row.title.clone()))
                        .child(div().flex_1().min_w_0().child(kuvo_ui::TextInput::new(field).selector(format!("activity-cap-field-{}", row.window)).min_height(px(28.)).when(number, |input| input.unit("%")))),
                )
            });
            let whose = caps.own.clone().filter(|_| caps.why_not().is_none()).map(|own| {
                let follow = caps.follow.clone().unwrap_or_else(|| "Follow Settings".into());
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text_muted)
                    .child(own)
                    .child(Button::new("activity-caps-follow", follow).size(ButtonSize::Small).ghost().on_click(move |_, _, cx| on_follow(cx)))
            });
            let failure = state.failure.clone().map(|why| kuvo_ui::Notice::said("activity-caps-refused", kuvo_ui::Tone::Error, why));
            let note = caps.why_not().or_else(|| caps.note.clone()).map(|words| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(words));
            div().flex().flex_col().gap(space::S1).children(rows).children(whose).children(failure).children(note).into_any_element()
        }
    };
    Some(div().debug_selector(|| "activity-caps".into()).px(space::S2).pb(space::S1).flex().flex_col().gap(space::S1).child(top).child(body).into_any_element())
}

/// Shots only: a layout to show before it's built, drawn in the section's place in the whole
/// window (`bin/shots/plan_caps.rs`).
#[cfg(feature = "shots")]
pub struct Preview(pub std::rc::Rc<dyn Fn(&App) -> AnyElement>);

#[cfg(feature = "shots")]
impl gpui::Global for Preview {}
