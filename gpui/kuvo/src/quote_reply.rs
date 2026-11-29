//! Quoting what's selected in a transcript, the same in a conversation and a group chat: the bar
//! over a selection just finished ("Ask in side chat · Quote"), and the reply box Quote opens under
//! it. The reply box is its composer's (`Composer::reply_box`): it takes pictures as the composer's
//! field does, and Return adds the quote, with the reply, to the message as a chip. What's sent is
//! every app's quote (`kuvo_box::quoting`).

use std::rc::Rc;

use gpui::{AnyElement, App, Bounds, Context, Entity, Focusable as _, InteractiveElement, IntoElement, ParentElement, Pixels, Styled, Window, div, px};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, IconName,
    anchor::{Placement, Popover},
    selection::SelectionState,
    theme::{radius, space},
};

use crate::composer::Composer;

/// What a button on the bar does, to the view the transcript's in.
pub type OnBar<V> = Rc<dyn Fn(&mut V, &mut Window, &mut Context<V>)>;

/// A transcript's quoting: where the reply box was last placed (it stays there while its
/// selection's end is scrolled out of view).
#[derive(Default)]
pub struct Quoting {
    reply_at: Option<Bounds<Pixels>>,
}

impl Quoting {
    /// Quote, over what's selected (`text`): its reply box opens under it, the keyboard in it once
    /// it's drawn.
    pub fn open(&mut self, selection: &SelectionState, composer: &Entity<Composer>, text: &str, window: &mut Window, cx: &mut App) {
        if text.is_empty() {
            return;
        }
        composer.update(cx, |composer, cx| composer.start_reply(text, cx));
        selection.put_card_away();
        self.reply_at = selection.end_bounds();
        if let Some(field) = composer.read(cx).reply_field() {
            let focus = field.focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
    }

    /// The bar over a selection just finished: Ask in side chat (`aside`, where there are side
    /// chats) and Quote, above it, flipping at the window's edges by the app's one rule. It takes
    /// no keyboard, so ⌘C still copies; it goes with the selection, a press outside it, Escape, or
    /// its use (none while a reply box is open).
    pub fn bar<V: 'static>(&self, selection: &SelectionState, composer: &Entity<Composer>, aside: Option<OnBar<V>>, quote: OnBar<V>, cx: &mut Context<V>) -> Option<AnyElement> {
        if composer.read(cx).replying_to().is_some() {
            return None;
        }
        let area = selection.card_anchor()?;
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let aside = aside.map(|aside| {
            div()
                .flex()
                .items_center()
                .gap(space::S1)
                .child(div().debug_selector(|| "selection-side-chat".into()).child(Button::new("selection-side-chat", "Ask in side chat").icon(IconName::Message).ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, window, cx| aside(this, window, cx)))))
                .child(div().w(px(1.)).h(px(16.)).bg(c.border))
        });
        let selection = selection.clone();
        let card = div()
            .id("selection-card")
            .debug_selector(|| "selection-card".into())
            .occlude()
            .flex()
            .items_center()
            .gap(space::S1)
            .p(space::S1)
            .rounded(radius::NAV)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(theme.elevated_shadow())
            // (A press here is the card's: it neither starts a selection nor takes the keyboard.)
            .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            // A press anywhere else puts it away (the selection stays).
            .on_mouse_down_out(cx.listener(move |_, _, _, cx| {
                selection.put_card_away();
                cx.notify();
            }))
            .children(aside)
            .child(div().debug_selector(|| "selection-quote".into()).child(Button::new("selection-quote", "Quote").icon(IconName::Quote).ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, window, cx| quote(this, window, cx)))));
        Some(Popover::from_area("selection-card-motion", area, Placement::above(), card).into_any_element())
    }

    /// The reply box under a quoted selection, while one's being written. Escape lets it go, and
    /// so does a press outside it while nothing's written in it (what's written isn't lost to a
    /// stray click); added or let go, the selection goes with it.
    pub fn reply_box(&mut self, selection: &SelectionState, composer: &Entity<Composer>, cx: &mut App) -> Option<AnyElement> {
        let inside = composer.update(cx, |composer, cx| composer.reply_box(cx));
        let Some(inside) = inside else {
            if self.reply_at.take().is_some() {
                selection.clear();
            }
            return None;
        };
        let area = selection.end_bounds().or(self.reply_at)?;
        self.reply_at = Some(area);
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let composer = composer.clone();
        let card = div()
            .id("quote-reply-card")
            .debug_selector(|| "quote-reply-card".into())
            .occlude()
            .p(space::S3)
            .rounded(radius::POPOVER)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(theme.elevated_shadow())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(move |_, _, cx| {
                let written = composer.read(cx).reply_field().is_some_and(|field| !field.read(cx).text().trim().is_empty()) || !composer.read(cx).reply_attached().is_empty();
                if !written {
                    composer.update(cx, |composer, cx| composer.cancel_reply(cx));
                }
            })
            .child(inside);
        Some(Popover::from_area("quote-reply-motion", area, Placement::below(), card).into_any_element())
    }
}
