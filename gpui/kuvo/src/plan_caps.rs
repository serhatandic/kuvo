//! A bot's or session's own caps on its Activity card ("Pause At", #5768): one row for each of its
//! plan's 5-hour and weekly limits, with how much is used, a mark where its box holds the next
//! turn, and that share typed as a percentage. An empty field follows Settings › Usage, its
//! placeholder saying what. Under them only what's needed: whose stricter cap applies instead, why
//! they can't change here, Follow Settings. The box reads what's typed, refuses what isn't a cap in
//! its words, and says everything drawn here. Drawn only from a box that holds turns at caps.

use std::collections::{HashMap, VecDeque};

use gpui::{AnyElement, App, AppContext as _, Context, Entity, EntityId, Focusable as _, Hsla, InteractiveElement as _, IntoElement, ParentElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::plan_caps::{CapRow, ConversationCaps};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, StyledType, TypeSize, text_field::{TextField, TextFieldEvent}, theme::space};

use crate::work_bars::WorkBars;

/// What the card knows of its conversation's caps, and the fields they're typed in.
#[derive(Default)]
pub struct CapsState {
    /// As its box last said them; none before, or from a box without caps.
    caps: Option<ConversationCaps>,
    /// Read at least once (or couldn't be): until then it says it's reading.
    heard: bool,
    /// Why they couldn't be read last; what was read before then is no current reading.
    unread: Option<String>,
    /// The change its box refused last, and why, in its words.
    refused: Option<(Change, String)>,
    fields: Vec<CapField>,
    /// A read is under way; `again` once something changed meanwhile, so it's read once more, and
    /// `outdated` once a change took meanwhile, so what it says is left.
    reading: bool,
    again: bool,
    outdated: bool,
    /// The change on its way, and those after it: each is sent from the version the one before
    /// it made (left a field by clicking Follow Settings, say).
    sending: Option<Change>,
    next: VecDeque<Change>,
    /// The card shows them now.
    shown: bool,
    /// Counts whose caps these are: an answer about the conversation before is left.
    owner: u64,
    /// Reads again as the box says a reading, a reset or a cap changed, while the card shows.
    following: Option<Task<()>>,
}

struct CapField {
    /// `session` or `weekly`.
    window: String,
    field: Entity<TextField>,
    /// What its box last said belongs in it: other words in it are being typed.
    said: String,
    _typed: Subscription,
}

#[derive(Clone, Debug, PartialEq)]
enum Change {
    Type { window: String, typed: String },
    Follow,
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

    /// The card shows them now.
    pub(crate) fn shows(&self) -> bool {
        self.shown
    }
}

/// The card shows them now, or not: read and followed while it does.
pub(crate) fn show(bars: &mut WorkBars, shown: bool, cx: &mut Context<WorkBars>) {
    bars.caps.shown = shown;
    if !shown {
        bars.caps.following = None;
        return;
    }
    read(bars, cx);
    if bars.caps.following.is_none() && bars.is_live() && bars.client().streams() {
        let follow = bars.client().follow_usage();
        bars.caps.following = Some(cx.spawn(async move |this, cx| {
            // (One it can't follow now is read too: its box says why, or has them anyway.)
            while follow.updates().recv().await.is_ok() {
                if this.update(cx, |bars, cx| read(bars, cx)).is_err() {
                    break;
                }
            }
        }));
    }
}

/// Another conversation's (a session known to be a bot's now): nothing of the one before stays.
pub(crate) fn forget(bars: &mut WorkBars) {
    bars.caps = CapsState { owner: bars.caps.owner + 1, ..Default::default() };
}

/// Reads its caps and its plan's use again.
pub fn read(bars: &mut WorkBars, cx: &mut Context<WorkBars>) {
    if bars.caps.reading {
        bars.caps.again = true;
        return;
    }
    bars.caps.reading = true;
    let owner = bars.caps.owner;
    let (client, conversation, session) = (bars.client().clone(), bars.cap_owner(), bars.session().to_owned());
    bars.run(cx, move || client.conversation_caps(&conversation, &session), move |bars, result, cx| {
        if bars.caps.owner != owner {
            return;
        }
        bars.caps.reading = false;
        let again = std::mem::take(&mut bars.caps.again);
        if std::mem::take(&mut bars.caps.outdated) {
            read(bars, cx);
            return;
        }
        bars.caps.heard = true;
        match result {
            // (A refusal said before this read stays until the next change takes.)
            Ok(caps) => {
                bars.caps.unread = None;
                take(bars, caps, None, cx);
            }
            Err(error) => bars.caps.unread = Some(kuvo_box::accounts::said(&error)),
        }
        cx.notify();
        if again {
            read(bars, cx);
        }
    });
}

/// The caps as its box says them now: each field shows what's set (empty: it follows Settings),
/// but one being typed in keeps its words, unless `taken` is the change that sent them.
fn take(bars: &mut WorkBars, caps: Option<ConversationCaps>, taken: Option<&Change>, cx: &mut Context<WorkBars>) {
    let Some(caps) = caps else {
        bars.caps.caps = None;
        bars.caps.fields.clear();
        return;
    };
    let read_only = caps.why_not().is_some();
    for row in &caps.rows {
        if let Some(field) = bars.caps.fields.iter_mut().find(|field| field.window == row.window) {
            let text = field.field.read(cx).text().to_owned();
            let sent = match taken {
                Some(Change::Follow) => true,
                Some(Change::Type { window, typed }) => *window == row.window && typed.as_str() == text.trim(),
                None => false,
            };
            let settled = read_only || sent || text == field.said;
            field.said = row.value.clone();
            field.field.update(cx, |field, cx| {
                field.set_placeholder(row.placeholder.clone());
                if settled && text != row.value {
                    field.set_text(row.value.clone(), cx);
                }
                field.set_read_only(read_only, cx);
            });
            continue;
        }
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
        bars.caps.fields.push(CapField { window: row.window.clone(), field, said: row.value.clone(), _typed: typed });
    }
    bars.caps.caps = Some(caps);
}

fn put_back(bars: &mut WorkBars, window: &str, cx: &mut Context<WorkBars>) {
    let Some(field) = bars.caps.fields.iter().find(|field| field.window == window) else { return };
    let (field, said) = (field.field.clone(), field.said.clone());
    field.update(cx, |field, cx| field.set_text(said, cx));
    if matches!(&bars.caps.refused, Some((Change::Type { window: refused, .. }, _)) if refused == window) {
        bars.caps.refused = None;
    }
    cx.notify();
}

/// What's typed in `window`'s field, sent where it differs from what's set, or on its way there.
pub(crate) fn save(bars: &mut WorkBars, window: &str, cx: &mut Context<WorkBars>) {
    let Some(caps) = &bars.caps.caps else { return };
    let Some(field) = bars.caps.field(window) else { return };
    let typed = field.read(cx).text().trim().to_owned();
    let on_its_way = bars.caps.sending.iter().chain(&bars.caps.next).rev().find_map(|change| match change {
        Change::Type { window: sent, typed } => (sent == window).then_some(typed.as_str()),
        Change::Follow => Some(""),
    });
    let set = on_its_way.or_else(|| caps.rows.iter().find(|row| row.window == window).map(|row| row.value.as_str()));
    if caps.why_not().is_some() || set == Some(typed.as_str()) {
        return;
    }
    bars.caps.next.push_back(Change::Type { window: window.to_owned(), typed });
    send(bars, cx);
}

/// Both windows follow Settings again, whatever else was to be sent.
pub(crate) fn follow(bars: &mut WorkBars, cx: &mut Context<WorkBars>) {
    if bars.caps.caps.as_ref().is_none_or(|caps| caps.why_not().is_some()) {
        return;
    }
    bars.caps.next.clear();
    bars.caps.next.push_back(Change::Follow);
    send(bars, cx);
}

/// Sends the next change, once none is on its way, from the caps as they are then.
fn send(bars: &mut WorkBars, cx: &mut Context<WorkBars>) {
    if bars.caps.sending.is_some() {
        return;
    }
    let Some(based) = bars.caps.caps.as_ref().map(|caps| caps.based.clone()) else { return };
    let Some(change) = bars.caps.next.pop_front() else { return };
    bars.caps.sending = Some(change.clone());
    let owner = bars.caps.owner;
    let (client, conversation, session) = (bars.client().clone(), bars.cap_owner(), bars.session().to_owned());
    let sent = change.clone();
    let work = move || match sent {
        Change::Type { window, typed } => client.type_conversation_cap(&conversation, &session, &window, &typed, &based),
        Change::Follow => client.follow_settings_caps(&conversation, &session, &based),
    };
    bars.run(cx, work, move |bars, result, cx| {
        if bars.caps.owner != owner {
            return;
        }
        bars.caps.sending = None;
        changed(bars, change, result, cx);
        send(bars, cx);
    });
}

/// The caps as they are after `change`, or why its box refused it, with what was typed kept.
fn changed(bars: &mut WorkBars, change: Change, result: kuvo_box::Result<ConversationCaps>, cx: &mut Context<WorkBars>) {
    match result {
        Ok(caps) => {
            // (Another window's refusal stays with the words it's about.)
            let stays = match (&bars.caps.refused, &change) {
                (Some((Change::Type { window: refused, .. }, _)), Change::Type { window, .. }) => refused != window,
                _ => false,
            };
            if !stays {
                bars.caps.refused = None;
            }
            bars.caps.unread = None;
            // (A read under way may say how it was before this.)
            bars.caps.outdated = bars.caps.reading;
            take(bars, Some(caps), Some(&change), cx);
        }
        Err(error) => {
            // Changed elsewhere since it was read: read again, nothing more sent over what's new.
            let stale = matches!(&error, kuvo_box::Error::Refused(refusal) if refusal.status == 409);
            bars.caps.refused = Some((change, kuvo_box::accounts::said(&error)));
            if stale {
                bars.caps.next.clear();
                read(bars, cx);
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

/// The section: "Pause At", a row for each window, and under them only what's needed. None from
/// a box without caps.
pub(crate) fn section(bars: &WorkBars, on_follow: impl Fn(&mut App) + 'static, cx: &App) -> Option<AnyElement> {
    let c = cx.theme().colors.clone();
    let state = &bars.caps;
    if state.heard && state.caps.is_none() && state.unread.is_none() {
        return None;
    }
    let top = div()
        .h(px(24.))
        .flex()
        .items_center()
        .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Pause At"));
    let caption = |words: String, color: Hsla| div().text_ui(TypeSize::Caption).text_color(color).child(words);
    let unread = state.unread.as_ref().map(|why| kuvo_ui::Notice::said("activity-caps-unread", kuvo_ui::Tone::Warning, format!("Caps couldn’t be read: {why}")));
    let body: AnyElement = match &state.caps {
        None if !state.heard => kuvo_ui::LoadingLabel::new("activity-caps-reading", "Reading caps…").compact().into_any_element(),
        None => div().children(unread).into_any_element(),
        Some(caps) => {
            let why_not = caps.why_not();
            let rows: Vec<AnyElement> = caps.rows.iter().filter_map(|row| cap_row(state, row, why_not.is_some(), cx)).collect();
            // (Read before and not now: what's in force may have changed since.)
            let stricter = caps.rows.iter().filter(|_| state.unread.is_none()).filter_map(|row| {
                let selector = format!("activity-cap-stricter-{}", row.window);
                Some(caption(row.stricter.clone()?, c.warning_text).debug_selector(move || selector))
            });
            let refused = state.refused.as_ref().map(|(_, why)| kuvo_ui::Notice::said("activity-caps-refused", kuvo_ui::Tone::Error, why.clone()));
            let follow = caps.follow.clone().filter(|_| why_not.is_none()).map(|words| {
                div().flex().justify_end().child(Button::new("activity-caps-follow", words).size(ButtonSize::Small).ghost().on_click(move |_, _, cx| on_follow(cx)))
            });
            div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .children(rows)
                .children(stricter)
                .children(unread)
                .children(refused)
                .children(why_not.map(|why| caption(why, c.text_faint)))
                .children(follow)
                .into_any_element()
        }
    };
    Some(div().debug_selector(|| "activity-caps".into()).px(kuvo_ui::popover::ROW_SIDE).pb(space::S1).flex().flex_col().gap(space::S1).child(top).child(body).into_any_element())
}

/// One window: its name, how much is used with a mark where it pauses, and the share typed. With
/// no current reading its words stand in the meter's place: an empty one would say none is used.
fn cap_row(state: &CapsState, row: &CapRow, read_only: bool, cx: &App) -> Option<AnyElement> {
    let c = &cx.theme().colors;
    let number = row.value.parse::<u8>().is_ok();
    let used = match row.meter.filter(|_| state.unread.is_none()) {
        Some(meter) => {
            let warns = meter.near || row.stricter.is_some();
            kuvo_ui::Meter::new((meter.used as f32).max(0.015))
                .thin()
                .color(if warns { c.warning } else { c.text_muted })
                .tick(row.cap.as_ref().map(|cap| f32::from(cap.percent) / 100.), if warns { c.warning } else { c.border_strong })
                .selector(format!("activity-cap-meter-{}", row.window))
                .into_any_element()
        }
        None => {
            let selector = format!("activity-cap-unread-{}", row.window);
            let words = row.unread.clone().unwrap_or_else(|| "No current reading".into());
            div().debug_selector(move || selector).truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(words).into_any_element()
        }
    };
    let share = if read_only {
        let words = match row.value.as_str() {
            "" => row.placeholder.clone(),
            value if number => format!("{value}%"),
            value => value.to_owned(),
        };
        let selector = format!("activity-cap-share-{}", row.window);
        div().debug_selector(move || selector).text_ui(TypeSize::Caption).text_color(c.text_muted).child(words).into_any_element()
    } else {
        let field = state.field(&row.window)?;
        kuvo_ui::TextInput::new(field).selector(format!("activity-cap-field-{}", row.window)).min_height(px(26.)).when(number, |input| input.unit("%")).into_any_element()
    };
    let selector = format!("activity-cap-{}", row.window);
    Some(
        div()
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().w(px(52.)).flex_none().text_ui(TypeSize::Caption).text_color(c.text_muted).child(row.short.clone().unwrap_or_else(|| row.title.clone())))
            .child(div().flex_1().min_w_0().child(used))
            .child(div().w(px(64.)).flex_none().child(share))
            .into_any_element(),
    )
}
