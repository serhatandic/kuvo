//! Controls for adjusting a limit independently of a reading.
//! Both positions are on the same scale. The caller supplies the snapped position,
//! drag state and words. No settings or account state live in these pieces.

use crate::{
    ActiveTheme, Icon, IconName, IconSize, Meter, StyledType, TypeSize,
    icon::Mark,
    theme::{radius, space},
};
use gpui::{AnyElement, App, CursorStyle, Div, Hsla, IntoElement, ParentElement, Styled, div, relative};

use gpui::{InteractiveElement, MouseButton, MouseMoveEvent, MouseUpEvent, Window, canvas};
use std::{cell::Cell, rc::Rc};

/// Preview only during the gesture. Release is the one write, even outside the strip.
#[derive(Clone, Copy)]
pub enum Change {
    Preview(f32),
    Commit(f32),
    Cancel,
}

pub fn adjustable(
    strip: Div,
    id: String,
    dragging: bool,
    position: f32,
    step: f32,
    change: impl Fn(Change, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let bounds = Rc::new(Cell::new(None::<gpui::Bounds<gpui::Pixels>>));
    let down = bounds.clone();
    // A fast press and release can arrive within the same frame.
    let active = Rc::new(Cell::new(dragging));
    let pressed = active.clone();
    let moving = active.clone();
    let change = Rc::new(change);
    let start = change.clone();
    let key = change.clone();
    let focus = change.clone();
    let c = |x: gpui::Pixels, b: gpui::Bounds<gpui::Pixels>| ((x - b.left()) / b.size.width).clamp(0., 1.);
    strip
        .id(gpui::SharedString::from(id.clone()))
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

/// A controlled slider face. Attach the gesture to the entire returned strip,
/// including the space above and below the meter. The fill stays put while dragging.
pub struct LimitSlider {
    pub reading: f32,
    pub fill: Hsla,
    pub position: f32,
    pub dragging: bool,
    pub ink: Hsla,
    /// Named for tests on its meter, where the caller has a name for it.
    pub selector: Option<gpui::SharedString>,
}

impl LimitSlider {
    pub fn strip(self, cx: &App) -> Div {
        let c = &cx.theme().colors;
        let (width, height) = (space::S1_5, space::S4);
        let hit = space::S6;
        let thumb = div()
            .absolute()
            .left(relative(self.position.clamp(0., 1.)))
            .top((hit - height) / 2.)
            .ml(-width / 2.)
            .w(width)
            .h(height)
            .rounded(radius::PILL)
            .border_1()
            .border_color(c.elevated)
            .bg(self.ink);
        let thumb = if self.dragging {
            thumb.child(
                div()
                    .absolute()
                    .left(-space::S1)
                    .right(-space::S1)
                    .top(-space::S1)
                    .bottom(-space::S1)
                    .rounded(radius::PILL)
                    .bg(self.ink.opacity(0.16)),
            )
        } else {
            thumb
        };
        let meter = Meter::new(self.reading).thin().color(self.fill);
        let meter = match self.selector {
            Some(selector) => meter.selector(selector),
            None => meter,
        };
        div()
            .relative()
            .w_full()
            .h(hit)
            .flex_none()
            .flex()
            .flex_col()
            .justify_center()
            .child(meter)
            .child(thumb)
    }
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
            .ml(if i == 0 { gpui::px(0.) } else { -space::S1 })
            .bg(c.elevated)
            .border_1()
            .border_color(c.border_strong)
            .flex()
            .items_center()
            .justify_center()
            .child(face)
    }))
}

/// The two parts of a name that stack rather than shorten together (a model over its span).
#[derive(Clone)]
pub struct UsageNameParts {
    pub lead: gpui::SharedString,
    pub span: gpui::SharedString,
    pub lead_selector: Option<gpui::SharedString>,
    pub span_selector: Option<gpui::SharedString>,
}

/// The meter always shows usage. Only a drag replaces its percentage with
/// the snapped setting. The reset stays beside the readout at the right.
pub struct UsageTrack {
    pub name: gpui::SharedString,
    pub reset: gpui::SharedString,
    pub usage: gpui::SharedString,
    pub preview: gpui::SharedString,
    pub slider: LimitSlider,
    /// Named for tests: the line's name, percentage and reset words.
    pub name_selector: Option<gpui::SharedString>,
    pub name_parts: Option<UsageNameParts>,
    pub percent_selector: Option<gpui::SharedString>,
    pub reset_selector: Option<gpui::SharedString>,
    pub reset_words_selector: Option<gpui::SharedString>,
}

impl UsageTrack {
    pub fn row(self, cx: &App, control: impl FnOnce(Div) -> AnyElement) -> Div {
        let c = &cx.theme().colors;
        let dragging = self.slider.dragging;
        let show_reset = !self.reset.is_empty();
        let reset_words = self.reset.clone();
        let reset = show_reset.then(|| {
            let words = match self.reset_words_selector.clone() {
                Some(selector) => div().debug_selector(move || selector.to_string()).child(reset_words.clone()),
                None => div().child(reset_words.clone()),
            };
            let reset = div().flex_none().text_ui(TypeSize::Caption).child(words);
            match self.reset_selector.clone() {
                Some(selector) => reset.debug_selector(move || selector.to_string()).into_any_element(),
                None => reset.into_any_element(),
            }
        });
        let usage_text = if dragging { self.preview.clone() } else { self.usage.clone() };
        let percent = div().flex_none().medium().text_color(if dragging { c.accent_text } else { c.text });
        let percent = match self.percent_selector.clone() {
            Some(selector) => {
                let outer = selector.clone();
                let inner = format!("{selector}-{usage_text}");
                percent.debug_selector(move || outer.to_string()).child(div().debug_selector(move || inner.clone()).child(usage_text))
            }
            None => percent.child(usage_text),
        };
        let name = match self.name_parts.clone() {
            Some(parts) => {
                let lead = div().max_w_full().truncate().child(parts.lead);
                let lead = match parts.lead_selector {
                    Some(selector) => lead.debug_selector(move || selector.to_string()),
                    None => lead,
                };
                let span = div().max_w_full().truncate().child(parts.span);
                let span = match parts.span_selector {
                    Some(selector) => span.debug_selector(move || selector.to_string()),
                    None => span,
                };
                div().flex_1().min_w_0().overflow_hidden().text_color(c.text).flex().flex_col().justify_center().items_start().text_ui(TypeSize::Caption).child(lead).child(span)
            }
            None => div().min_w_0().flex_1().truncate().child(self.name.clone()),
        };
        let name = match self.name_selector.clone() {
            Some(selector) => name.debug_selector(move || selector.to_string()),
            None => name,
        };
        let head = div()
            .flex()
            .items_center()
            .gap(space::S1_5)
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .child(name)
            .children(reset)
            .children(show_reset.then_some("·"))
            .child(percent);
        div()
            .px(crate::popover::ROW_SIDE)
            .pt(space::S3)
            .flex()
            .flex_col()
            .child(head)
            .child(control(self.slider.strip(cx).mt(-space::S1)))
    }
}
