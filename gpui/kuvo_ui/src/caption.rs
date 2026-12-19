//! The controls in a client-drawn title bar. Windows takes its own non-client
//! clicks. Linux asks the application to perform each window operation.

use crate::{
    ActiveTheme, Button, ButtonSize, IconName, IconSize,
    theme::{caption, space},
};
use gpui::{AnyElement, App, IntoElement, MouseButton, Pixels, WindowButton, WindowControlArea, div, prelude::*, px};

pub fn menu_button(open: bool, cx: &App) -> Button {
    let color = cx.theme().colors.icon_on;
    let lines = div().flex().flex_col().gap(px(3.)).children((0..3).map(|_| div().w(space::S4).h(px(1.5)).rounded_full().bg(color)));
    Button::mark_only("app-menu", lines, "Kuvo menu").accessible_name("Kuvo menu").selected(open).tooltip_keys("F10")
}

/// Also used for the preview on hosts without the Windows system font.
fn outline(button: WindowButton, restore: bool, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let square = || div().size(caption::MARK).border_1().border_color(c.text).rounded(px(1.));
    match button {
        WindowButton::Close => crate::Icon::new(IconName::Close).size(IconSize::Medium).color(c.text).into_any_element(),
        WindowButton::Minimize => div().w(caption::MARK).h(px(1.)).bg(c.text).into_any_element(),
        WindowButton::Maximize if restore => div()
            .relative()
            .size(space::S3)
            .child(square().absolute().top_0().right_0())
            .child(square().absolute().bottom_0().left_0().bg(c.background))
            .into_any_element(),
        WindowButton::Maximize => square().into_any_element(),
    }
}

pub fn windows(height: Pixels, maximized: bool, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let cell = |button: WindowButton| {
        let (name, label, glyph, area) = match button {
            WindowButton::Minimize => ("window-minimize", "Minimize", "\u{E921}", WindowControlArea::Min),
            WindowButton::Maximize if maximized => ("window-restore", "Restore", "\u{E923}", WindowControlArea::Max),
            WindowButton::Maximize => ("window-maximize", "Maximize", "\u{E922}", WindowControlArea::Max),
            WindowButton::Close => ("window-close", "Close", "\u{E8BB}", WindowControlArea::Close),
        };
        let (hover, ink, pressed) = if button == WindowButton::Close {
            let (red, white) = caption::close_hover();
            (red, white, red.opacity(0.8))
        } else {
            (c.hover, c.text, c.pressed)
        };
        div()
            .id(name)
            .role(gpui::Role::Button)
            .aria_label(label)
            .debug_selector(move || name.into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(caption::WIDTH)
            .h(height)
            .occlude()
            .font_family("Segoe Fluent Icons")
            .text_size(caption::MARK)
            .text_color(c.text)
            .hover(move |s| s.bg(hover).text_color(ink))
            .active(move |s| s.bg(pressed).text_color(ink))
            .window_control_area(area)
            .child(if cfg!(windows) { glyph.into_any_element() } else { outline(button, maximized, cx) })
    };
    div()
        .flex()
        .flex_none()
        .child(cell(WindowButton::Minimize))
        .child(cell(WindowButton::Maximize))
        .child(cell(WindowButton::Close))
        .into_any_element()
}

/// One end of a Linux title bar, in the order requested by the desktop.
pub fn linux(buttons: &[WindowButton], maximized: bool, cx: &App) -> Option<AnyElement> {
    if buttons.is_empty() {
        return None;
    }
    let single = buttons == [WindowButton::Close];
    let row = div()
        .flex()
        .items_center()
        .flex_none()
        .px(if single { space::S3 } else { space::S2 })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .children(buttons.iter().copied().map(|button| {
            let (id, name) = match button {
                WindowButton::Close => ("window-close", "Close"),
                WindowButton::Minimize => ("window-minimize", "Minimize"),
                WindowButton::Maximize if maximized => ("window-restore", "Restore"),
                WindowButton::Maximize => ("window-maximize", "Maximize"),
            };
            let control = if button == WindowButton::Close {
                Button::icon_only(id, IconName::Close, name)
                    .icon_size(IconSize::Medium)
                    .when(single, |b| b.pill().size(ButtonSize::Row).selected(true))
            } else {
                Button::mark_only(id, outline(button, maximized, cx), name)
            };
            control.accessible_name(name).on_click(move |_, window, _| match button {
                WindowButton::Close => window.remove_window(),
                WindowButton::Maximize => window.zoom_window(),
                WindowButton::Minimize => window.minimize_window(),
            })
        }));
    Some(row.into_any_element())
}

/// The compositor needs a resize request on the uncovered edges of a client
/// frame. Keep the grips inside the window and off tiled edges.
pub fn resize_edges(window: &gpui::Window) -> Option<AnyElement> {
    use gpui::{CursorStyle as Cursor, Decorations, ResizeEdge::*};
    let Decorations::Client { tiling } = window.window_decorations() else { return None };
    if !window.is_resizable() || window.is_fullscreen() || window.is_maximized() {
        return None;
    }
    let grip = |edge| {
        let cursor = match edge {
            Top | Bottom => Cursor::ResizeUpDown,
            Left | Right => Cursor::ResizeLeftRight,
            TopLeft | BottomRight => Cursor::ResizeUpLeftDownRight,
            TopRight | BottomLeft => Cursor::ResizeUpRightDownLeft,
        };
        div().absolute().occlude().cursor(cursor).on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.start_window_resize(edge);
            cx.stop_propagation();
        })
    };
    let side = space::S1;
    let corner = space::S2;
    Some(
        div()
            .absolute()
            .inset_0()
            .when(!tiling.left, |d| d.child(grip(Left).left_0().w(side).h_full()))
            .when(!tiling.right, |d| d.child(grip(Right).right_0().w(side).h_full()))
            .when(!tiling.top, |d| d.child(grip(Top).top_0().h(side).w_full()))
            .when(!tiling.bottom, |d| d.child(grip(Bottom).bottom_0().h(side).w_full()))
            .when(!tiling.top && !tiling.left, |d| d.child(grip(TopLeft).top_0().left_0().size(corner)))
            .when(!tiling.top && !tiling.right, |d| d.child(grip(TopRight).top_0().right_0().size(corner)))
            .when(!tiling.bottom && !tiling.left, |d| d.child(grip(BottomLeft).bottom_0().left_0().size(corner)))
            .when(!tiling.bottom && !tiling.right, |d| d.child(grip(BottomRight).bottom_0().right_0().size(corner)))
            .into_any_element(),
    )
}
