//! Keys, as they're shown: a key cap, and a shortcut's keystrokes as caps.
//!
//! Two forms of the one cap:
//!
//! - a hint ([`KeyCap::new`]): a small outlined cap after a label, saying which key does the same
//!   (Return on a dialog's main button, a numbered answer's 1, a menu row's ⌘K);
//! - a key ([`KeyCap::key`]): drawn as the keyboard's own key, filled, a firmer edge at its foot,
//!   where the keys are the point (the shortcuts list).
//!
//! [`KeyButton`] is a hint you can press, for a key that does something here and now (Tab, taking
//! what's suggested in the message box).
//!
//! [`Keystrokes`] lays out a whole shortcut as keys: a cap for each held key, then one for the
//! key, in a cluster for each keystroke of a chord. Off a Mac, keys are said as Windows and Linux
//! keyboards name them ([`crate::button::keys_said`]).
//!
//! (The usual key binding piece, a key per cap with the platform's own glyphs, kept to the two
//! looks Kuvo uses: a hint inside a control, and a key on a page.)

use std::rc::Rc;

use gpui::{App, ClickEvent, Hsla, InteractiveElement as _, IntoElement, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::theme::{ActiveTheme, StyledType, TypeSize, radius, scaled, space};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    Hint,
    Key,
}

/// One key cap.
#[derive(IntoElement)]
pub struct KeyCap {
    keys: SharedString,
    form: Form,
    on_fill: Option<Hsla>,
    faint: bool,
}

impl KeyCap {
    /// A hint: the keys that do the same, in a small outlined cap (18 px).
    pub fn new(keys: impl Into<SharedString>) -> Self {
        Self { keys: keys.into(), form: Form::Hint, on_fill: None, faint: false }
    }

    /// A key, as the keyboard draws one (22 px): filled, a firmer edge at its foot.
    pub fn key(key: impl Into<SharedString>) -> Self {
        Self { keys: key.into(), form: Form::Key, on_fill: None, faint: false }
    }

    /// A hint on a filled button: its words' colour, and an edge of the same, fainter.
    pub fn on_fill(mut self, text: Hsla) -> Self {
        self.on_fill = Some(text);
        self
    }

    /// Off, with what it's on: its words faint.
    pub fn faint(mut self, faint: bool) -> Self {
        self.faint = faint;
        self
    }
}

impl RenderOnce for KeyCap {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        match self.form {
            Form::Hint => {
                let keys = crate::button::keys_said(self.keys);
                let (border, color) = match self.on_fill {
                    Some(text) => (text.opacity(0.35), text),
                    None => (c.border_strong, c.text_muted),
                };
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .min_w(scaled(px(18.)))
                    .h(scaled(px(18.)))
                    .px(space::S1)
                    .rounded(radius::SMALL)
                    .border_1()
                    .border_color(border)
                    .text_ui(TypeSize::Caption)
                    .regular()
                    .text_color(if self.faint { c.text_faint } else { color })
                    .child(keys)
            }
            Form::Key => {
                // (A held key alone is "Ctrl+" said off a Mac: its cap is "Ctrl". The "+" key
                // stays "+".)
                let key: SharedString = if cfg!(target_os = "macos") || self.keys == "+" {
                    self.keys
                } else {
                    crate::button::keys_off_the_mac(&self.keys).trim_end_matches('+').to_owned().into()
                };
                let word = key.chars().count() > 2;
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .h(scaled(px(22.)))
                    .min_w(scaled(px(22.)))
                    .px(if word { space::S1_5 } else { space::S1 })
                    .rounded(px(5.))
                    .bg(c.element)
                    .border_1()
                    .border_color(c.border)
                    .shadow(vec![gpui::BoxShadow { color: c.border_strong, offset: gpui::point(px(0.), px(1.)), blur_radius: px(0.), spread_radius: px(0.), inset: false }])
                    .text_ui(if word { TypeSize::Caption } else { TypeSize::Small })
                    .text_color(if self.faint { c.text_faint } else { c.text })
                    .child(key)
            }
        }
    }
}

/// A key's cap that can be pressed too, doing what the key does: as tall as the button it's beside,
/// its cap a hint's.
#[derive(IntoElement)]
pub struct KeyButton {
    id: SharedString,
    keys: SharedString,
    name: SharedString,
    on_click: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
}

impl KeyButton {
    /// `name` says what it does, on hover and to a screen reader.
    pub fn new(id: impl Into<SharedString>, keys: impl Into<SharedString>, name: impl Into<SharedString>) -> Self {
        Self { id: id.into(), keys: keys.into(), name: name.into(), on_click: None }
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for KeyButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (hover, pressed) = (c.hover, c.pressed);
        let (id, name) = (self.id.clone(), self.name.clone());
        div()
            .id(self.id)
            .debug_selector(move || id.to_string())
            .role(gpui::Role::Button)
            .aria_label(self.name)
            .flex()
            .flex_none()
            .items_center()
            .h(scaled(px(32.)))
            .px(space::S1_5)
            .rounded(radius::NAV)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            // (Pressed, the keyboard stays where it is: in the field it writes in.)
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default())
            .when_some(self.on_click, |d, on_click| d.on_click(move |event, window, cx| on_click(event, window, cx)))
            .tooltip(move |_, cx| crate::menu::Tooltip::new(name.clone()).build(cx))
            .child(KeyCap::new(self.keys))
    }
}

/// A shortcut as keys (a chord's keystrokes spaced: "⌘K ⌘S"): a cap for each held key, then one
/// for the key, in a cluster for each keystroke.
#[derive(IntoElement)]
pub struct Keystrokes {
    keys: SharedString,
}

impl Keystrokes {
    pub fn new(keys: impl Into<SharedString>) -> Self {
        Self { keys: keys.into() }
    }
}

/// A keystroke's caps: each held key on its own, then the key.
fn caps_of(keystroke: &str) -> Vec<String> {
    let mut caps = Vec::new();
    let mut rest = keystroke;
    while let Some(first) = rest.chars().next().filter(|ch| matches!(ch, '⌃' | '⌥' | '⇧' | '⌘')) {
        caps.push(first.to_string());
        rest = &rest[first.len_utf8()..];
    }
    if !rest.is_empty() {
        caps.push(rest.to_owned());
    }
    caps
}

impl RenderOnce for Keystrokes {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let clusters: Vec<_> = self.keys.split(' ').filter(|stroke| !stroke.is_empty()).map(caps_of).collect();
        div().flex().items_center().gap(space::S1).children(clusters.into_iter().map(|caps| {
            div().flex().items_center().gap(px(3.)).when(!caps.is_empty(), |d| d.children(caps.into_iter().map(KeyCap::key)))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::caps_of;

    #[test]
    fn a_keystroke_is_a_cap_for_each_held_key_then_the_key() {
        assert_eq!(caps_of("⌘⇧K"), ["⌘", "⇧", "K"]);
        assert_eq!(caps_of("Esc"), ["Esc"]);
        assert_eq!(caps_of("⌃2"), ["⌃", "2"]);
    }
}
