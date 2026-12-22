//! Controls for adjusting a limit independently of a reading.
//! Both positions are on the same scale. The caller supplies the snapped position,
//! drag state and words. No settings or account state live in these pieces.

use crate::{
    ActiveTheme, Icon, IconName, IconSize, Meter, StyledType, TypeSize,
    icon::Mark,
    theme::{radius, space},
};
use gpui::prelude::FluentBuilder;
use gpui::{
    App, Bounds, CursorStyle, Div, ElementId, Hsla, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, px, relative,
};
use std::{cell::Cell, rc::Rc};

/// Preview only during the gesture. Release is the one write, even outside the strip.
#[derive(Clone, Copy)]
pub enum Change {
    Preview(f32),
    Commit(f32),
    Cancel,
}

type OnChange = Rc<dyn Fn(Change, &mut Window, &mut App)>;
type OnPoint = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// The group a limit's whole row is, for its handle to show while the pointer is anywhere on it:
/// give the row that holds a [`LimitSlider`] `.group(LIMIT_ROW)` ([`UsageTrack`] does itself).
pub const LIMIT_ROW: &str = "limit-row";

/// The strip a slider is dragged on, above and below its bar.
const STRIP: Pixels = space::S6;
/// What cuts the handle out of the bar.
const CUT: Pixels = px(2.);

/// A bar of what's used, with the limit set on it. The fill stays put while the limit moves.
///
/// At rest a set limit is a thin mark across the bar, and one that's off is nothing at all. With
/// the pointer on its row ([`LIMIT_ROW`]) the handle shows: solid where a limit is set, open where
/// it's off. It takes the accent while it's dragged, and a ring under the keyboard. The whole strip
/// drags it; ← and → move it by a step.
#[derive(IntoElement)]
pub struct LimitSlider {
    id: SharedString,
    reading: Option<f32>,
    fill: Option<Hsla>,
    /// Where the limit is; none: off, the handle at the end.
    limit: Option<f32>,
    step: f32,
    dragging: bool,
    pointed: bool,
    change: Option<OnChange>,
    on_point: Option<OnPoint>,
    selector: Option<SharedString>,
}

impl LimitSlider {
    /// `reading`: what's used, 0 to 1; none where it isn't known.
    pub fn new(id: impl Into<SharedString>, reading: Option<f32>) -> Self {
        Self { id: id.into(), reading, fill: None, limit: None, step: 0.05, dragging: false, pointed: false, change: None, on_point: None, selector: None }
    }

    pub fn color(mut self, fill: Hsla) -> Self {
        self.fill = Some(fill);
        self
    }

    /// Where the limit is set, 0 to 1; none where it's off.
    pub fn limit(mut self, limit: Option<f32>) -> Self {
        self.limit = limit;
        self
    }

    /// How far ← and → move it.
    pub fn step(mut self, step: f32) -> Self {
        self.step = step;
        self
    }

    pub fn dragging(mut self, dragging: bool) -> Self {
        self.dragging = dragging;
        self
    }

    /// Drawn as under the pointer (the gallery, shots).
    pub fn pointed(mut self, pointed: bool) -> Self {
        self.pointed = pointed;
        self
    }

    /// Dragged or moved with the keyboard. Without it, a set limit is drawn and nothing moves.
    pub fn on_change(mut self, change: impl Fn(Change, &mut Window, &mut App) + 'static) -> Self {
        self.change = Some(Rc::new(change));
        self
    }

    /// The pointer came onto the strip, or left it.
    pub fn on_point(mut self, point: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_point = Some(Rc::new(point));
        self
    }

    /// Named for tests on its bar.
    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }
}

/// The thin mark a set limit is at rest.
fn resting_mark(id: &SharedString, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let selector = format!("{id}-mark");
    div()
        .debug_selector(move || selector)
        .w(space::S0_5 + CUT * 2.)
        .h(px(10.) + CUT * 2.)
        .p(CUT)
        .rounded(radius::PILL)
        .bg(c.elevated)
        .child(div().size_full().rounded(radius::PILL).bg(c.text))
}

/// The round handle, `how` it stands named for tests.
fn handle(id: &SharedString, set: bool, dragging: bool, focused: bool, cx: &App) -> Div {
    let c = &cx.theme().colors;
    let selector = format!("{id}-handle-{}", if dragging { "dragging" } else if set { "set" } else { "off" });
    let face = div().size_full().rounded(radius::PILL);
    div()
        .debug_selector(move || selector)
        .size(space::S3 + CUT * 2.)
        .p(CUT)
        .rounded(radius::PILL)
        .bg(c.elevated)
        .when(focused, |d| d.shadow(crate::button::focus_ring(c.accent)))
        .child(if dragging {
            face.bg(c.accent)
        } else if set {
            face.bg(c.text)
        } else {
            face.border(px(1.5)).border_color(c.icon)
        })
}

impl RenderOnce for LimitSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let fill = self.fill.unwrap_or(c.accent);
        let focus = window.use_keyed_state(ElementId::from((ElementId::from(self.id.clone()), "focus")), cx, |_, cx| cx.focus_handle()).read(cx).clone();
        let focused = self.change.is_some() && focus.is_focused(window) && window.last_input_was_keyboard();
        let position = self.limit.map_or(1., |at| at.clamp(0., 1.));
        let set = self.limit.is_some();
        let meter = self.reading.map_or_else(Meter::unknown, Meter::new).raised().color(fill);
        let meter = match self.selector.clone() {
            Some(selector) => meter.selector(selector),
            None => meter,
        };
        // (Centred on its place without a width of its own, whichever shape it has.)
        let at = |shape: Div| div().absolute().top_0().h(STRIP).w(px(0.)).left(relative(position)).flex().items_center().justify_center().child(shape.flex_none());
        let shown = self.pointed || self.dragging || focused;
        let mark = (set && !shown).then(|| at(resting_mark(&self.id, cx)).group_hover(LIMIT_ROW, |s| s.invisible()));
        let mark = mark.filter(|_| self.reading.is_some());
        let handle = (self.change.is_some() || self.dragging).then(|| at(handle(&self.id, set, self.dragging, focused, cx)).when(!shown, |d| d.invisible().group_hover(LIMIT_ROW, |s| s.visible())));
        let strip = div().relative().w_full().h(STRIP).flex_none().flex().flex_col().justify_center().child(meter).children(mark).children(handle);
        let id = self.id.clone();
        let selector = id.to_string();
        let strip = match self.change {
            Some(change) => adjustable(strip.track_focus(&focus), id.to_string(), self.dragging, position, self.step, change),
            None => strip.id(id).debug_selector(move || format!("{selector}-still")),
        };
        strip.when_some(self.on_point, |d, point| d.on_hover(move |on, window, cx| point(*on, window, cx)))
    }
}

/// The gesture over a whole strip: press or drag anywhere on it, release to write, Escape to let
/// go, and the arrow keys by a step.
fn adjustable(strip: Div, id: String, dragging: bool, position: f32, step: f32, change: OnChange) -> gpui::Stateful<Div> {
    let bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    let down = bounds.clone();
    // A fast press and release can arrive within the same frame.
    let active = Rc::new(Cell::new(dragging));
    let pressed = active.clone();
    let moving = active.clone();
    let start = change.clone();
    let key = change.clone();
    let focus = change.clone();
    let c = |x: Pixels, b: Bounds<Pixels>| ((x - b.left()) / b.size.width).clamp(0., 1.);
    strip
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id)
        .cursor(CursorStyle::ResizeLeftRight)
        .tab_index(0)
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if let Some(b) = down.get() {
                pressed.set(true);
                start(Change::Preview(c(event.position.x, b)), window, cx);
                cx.stop_propagation();
            }
        })
        .on_key_down(move |event, window, cx| {
            let value = match event.keystroke.key.as_str() {
                "left" => position - step,
                "right" => position + step,
                "escape" if dragging => {
                    key(Change::Cancel, window, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => return,
            };
            key(Change::Commit(value.clamp(0., 1.)), window, cx);
            cx.stop_propagation();
        })
        .child(
            canvas(
                move |b, _, _| bounds.set(Some(b)),
                move |b, _, window, _| {
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                        if moving.get() && phase.capture() && e.pressed_button == Some(MouseButton::Left) {
                            change(Change::Preview(c(e.position.x, b)), window, cx);
                        }
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                        if phase.capture() && e.button == MouseButton::Left && active.replace(false) {
                            focus(Change::Commit(c(e.position.x, b)), window, cx);
                        }
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
}

/// Already selected marks in display order. Unknown providers keep their place.
pub fn provider_stack(marks: impl IntoIterator<Item = (String, Option<Mark>)>, cx: &App) -> Div {
    let c = &cx.theme().colors;
    div().flex_none().flex().items_center().children(marks.into_iter().enumerate().map(|(i, (id, mark))| {
        let face = match mark {
            Some(mark) => mark.size(space::S3).into_any_element(),
            None => Icon::new(IconName::Bot).size(IconSize::XSmall).color(c.icon).into_any_element(),
        };
        div()
            .flex_none()
            .debug_selector(move || id)
            .size(space::S5)
            .rounded(radius::PILL)
            .ml(if i == 0 { px(0.) } else { -space::S1 })
            .bg(c.elevated)
            .border_1()
            .border_color(c.border_strong)
            .flex()
            .items_center()
            .justify_center()
            .child(face)
    }))
}

/// How a limit's reading stands, for its colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    Calm,
    /// Near its end.
    Near,
    UsedUp,
    /// Turns are held at the pause set on it.
    Paused,
    /// An old reading, or one of a level this app doesn't know: grey, and its figure quiet.
    Old,
    /// How full something is, which is no limit running out: grey, and its figure quiet.
    Plain,
}

/// The pause that can be set on a limit.
pub struct Pause {
    /// The share it pauses at, as it stands or as it's dragged; none where there's no pause.
    pub at: Option<f32>,
    pub dragging: bool,
    /// None while it can't be changed (it's being saved): the pause set is still drawn.
    pub change: Option<OnChange>,
    /// What the row says of it instead of a pause: under the pointer, and dragged.
    says: Option<(SharedString, SharedString)>,
    step: f32,
}

impl Pause {
    pub fn new(at: Option<f32>, dragging: bool, change: impl Fn(Change, &mut Window, &mut App) + 'static) -> Self {
        Self { at, dragging, change: Some(Rc::new(change)), says: None, step: 0.05 }
    }

    /// One that can't be changed now (it's being saved), drawn as it's set.
    pub fn still(at: f32) -> Self {
        Self { at: Some(at), dragging: false, change: None, says: None, step: 0.05 }
    }

    /// Something other than a pause is set here (where a conversation is summarized): what the row
    /// says while it's `pointed` at, and while it's `dragged`.
    pub fn says(mut self, pointed: impl Into<SharedString>, dragged: impl Into<SharedString>) -> Self {
        self.says = Some((pointed.into(), dragged.into()));
        self
    }

    /// How far ← and → move it, of the whole bar.
    pub fn step(mut self, step: f32) -> Self {
        self.step = step;
        self
    }
}

/// The one row every limit is, on every agent's usage card: its name, what there is to say of it
/// ("resets in 2h 3m"), the share used at the right edge, and a full-width bar under them. Always
/// 44 px high at the usual text size: while the pointer is on the bar, or the pause is dragged, its
/// words say the pause in the same place, and the share stays. A limit whose use isn't known has a
/// dash and a broken track.
#[derive(IntoElement)]
pub struct UsageTrack {
    id: SharedString,
    name: SharedString,
    words: SharedString,
    used: Option<f32>,
    reading: Reading,
    pause: Option<Pause>,
    pointed: bool,
    figure: Option<SharedString>,
}

impl UsageTrack {
    /// `used`: 0 to 1; none where it isn't known.
    pub fn new(id: impl Into<SharedString>, name: impl Into<SharedString>, used: Option<f32>, reading: Reading) -> Self {
        Self { id: id.into(), name: name.into(), words: SharedString::default(), used, reading, pause: None, pointed: false, figure: None }
    }

    /// At its right edge instead of the share: "113k of 1M".
    pub fn figure(mut self, figure: impl Into<SharedString>) -> Self {
        self.figure = Some(figure.into());
        self
    }

    pub fn words(mut self, words: impl Into<SharedString>) -> Self {
        self.words = words.into();
        self
    }

    pub fn pause(mut self, pause: Option<Pause>) -> Self {
        self.pause = pause;
        self
    }

    /// Drawn as with the pointer on its bar (the gallery, shots).
    pub fn pointed(mut self, pointed: bool) -> Self {
        self.pointed = pointed;
        self
    }
}

/// The row's height: its words, and the strip under them.
fn track_height() -> Pixels {
    crate::theme::scaled(px(18.)) + px(26.)
}

/// What a row says of its pause while the pointer or the keyboard is on it, and whether it's
/// about to pause at once.
fn pause_words(pause: &Pause, used: f32) -> (String, bool) {
    if let Some((pointed, dragged)) = &pause.says {
        return (if pause.dragging { dragged } else { pointed }.to_string(), false);
    }
    let percent = pause.at.map(|at| (at * 100.).round());
    match (percent, pause.dragging) {
        (None, false) => ("drag to set a pause".into(), false),
        (Some(at), false) => (format!("pauses at {at}%"), false),
        (None, true) => ("no pause".into(), false),
        (Some(at), true) if at <= (used * 100.).round() => (format!("pause at {at}%, pauses now"), true),
        (Some(at), true) => (format!("pause at {at}%"), false),
    }
}

impl RenderOnce for UsageTrack {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let id = self.id;
        let on_bar = window.use_keyed_state(ElementId::from((ElementId::from(id.clone()), "on-bar")), cx, |_, _| false);
        let movable = self.pause.as_ref().is_some_and(|pause| pause.change.is_some());
        let dragging = self.pause.as_ref().is_some_and(|pause| pause.dragging);
        let (fill, ink, how) = match self.reading {
            _ if self.used.is_none() => (c.text_faint, c.text_muted, "none"),
            Reading::Calm => (c.success, c.text, "calm"),
            Reading::Near => (c.warning, c.warning_text, "warning"),
            Reading::UsedUp => (c.danger, c.danger, "danger"),
            Reading::Paused => (c.warning, c.text, "paused"),
            Reading::Old => (c.text_faint, c.text_muted, "muted"),
            Reading::Plain => (c.text_muted, c.text_muted, "plain"),
        };
        // (A figure that isn't a share is quiet whatever it says: its words and its bar tell.)
        let ink = if self.figure.is_some() { c.text_muted } else { ink };
        let quiet = self.used.is_none() || self.reading == Reading::Old || self.figure.is_some();
        let about_pause = self.pause.as_ref().filter(|_| dragging || movable && (self.pointed || *on_bar.read(cx)));
        let (words, words_ink) = match about_pause.map(|pause| pause_words(pause, self.used.unwrap_or(0.))) {
            Some((words, now)) => (SharedString::from(words), if now { c.warning_text } else if dragging { c.accent_text } else { c.text_muted }),
            None => {
                let warns = self.reading == Reading::Paused || self.reading == Reading::Near && self.figure.is_some();
                (self.words, if warns && self.used.is_some() { c.warning_text } else { c.text_muted })
            }
        };
        let named = |part: &str| format!("{id}-{part}");
        let (name_at, words_at, said_at, percent_at) = (named("name"), named("words"), named(&format!("words-{words}")), named(&format!("percent-{how}")));
        let figured = self.figure.is_some();
        let percent = self.figure.map_or_else(
            || self.used.map_or_else(|| "–".to_owned(), |used| format!("{:.0}%", used.clamp(0., 1.) * 100.)),
            |figure| figure.to_string(),
        );
        let percent_said = format!("{percent_at}-{percent}");
        let head = div()
            .flex()
            .items_baseline()
            .gap(space::S2)
            .whitespace_nowrap()
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(div().debug_selector(move || name_at).flex_none().max_w(relative(0.75)).truncate().child(self.name))
            .child(
                div()
                    .debug_selector(move || words_at)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ui(TypeSize::Caption)
                    .text_color(words_ink)
                    .when(!words.is_empty(), |d| d.child(div().debug_selector(move || said_at).truncate().child(words))),
            )
            .child(
                div()
                    .debug_selector(move || percent_at)
                    .flex_none()
                    .tabular()
                    .text_color(ink)
                    .when(!quiet, |d| d.medium())
                    .when(figured, |d| d.text_ui(TypeSize::Caption))
                    .child(div().debug_selector(move || percent_said).child(percent)),
            );
        let slider = LimitSlider::new(format!("{id}-pause"), self.used)
            .color(fill)
            .selector(named(if quiet { "muted" } else { "toned" }))
            .pointed(self.pointed);
        let slider = match self.pause {
            Some(pause) => {
                let slider = slider.limit(pause.at).step(pause.step).dragging(pause.dragging).on_point(move |on, _, cx| on_bar.update(cx, |here, cx| {
                    *here = on;
                    cx.notify();
                }));
                match pause.change {
                    Some(change) => slider.on_change(move |event, window, cx| change(event, window, cx)),
                    None => slider,
                }
            }
            None => slider,
        };
        let row = id.to_string();
        div()
            .id(id)
            .group(LIMIT_ROW)
            .debug_selector(move || row)
            .flex_none()
            .h(track_height())
            .px(crate::popover::ROW_SIDE)
            .pt(space::S1_5)
            .flex()
            .flex_col()
            .child(head)
            .child(div().mt(-space::S1).child(slider))
    }
}
