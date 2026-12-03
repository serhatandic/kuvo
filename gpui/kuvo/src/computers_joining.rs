//! A machine still joining, in your computers' list: one quiet muted line in its row, in the box's
//! words, and a small Try Again while it waits. Nothing full-screen, no alarm colours; the row goes
//! once the box no longer lists it.

use gpui::{AnyElement, App, ClickEvent, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled, Window, div, px};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    small::spinner,
    theme::space,
};

/// The box's line: a muted clock while it waits, a small spinner while it's at it.
pub fn status_line(id: &str, words: String, waiting: bool, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let mark: AnyElement = if waiting {
        Icon::new(IconName::Clock).size(IconSize::XSmall).color(c.icon).into_any_element()
    } else {
        spinner(SharedString::from(format!("joining-spin-{id}")), IconSize::XSmall, c.text_muted).into_any_element()
    };
    let selector = format!("joining-line-{id}-{words}");
    div()
        .debug_selector(move || selector)
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(space::S1_5)
        .text_ui(TypeSize::Small)
        .text_color(c.text_muted)
        .child(div().w(px(12.)).flex_none().flex().items_center().justify_center().child(mark))
        .child(div().flex_1().min_w_0().truncate().child(words))
        .into_any_element()
}

/// Try Again, quiet and small; "Trying again…" and off while it's asked.
pub(crate) fn retry_button(id: &str, busy: bool, on_retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> AnyElement {
    let selector = format!("joining-retry-{id}");
    let button = Button::new(SharedString::from(selector.clone()), if busy { "Trying again…" } else { "Try Again" }).size(ButtonSize::Small);
    let button = if busy { button.disabled(true) } else { button.on_click(on_retry) };
    div()
        .debug_selector(move || selector)
        .flex_none()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(button)
        .into_any_element()
}
