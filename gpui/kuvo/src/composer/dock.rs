//! The composer where a conversation is read (a session's, a bot's, a group chat's), written once
//! for all of them (#5230): its transcript, which you select in and copy from, and the composer
//! floating over its foot, the transcript scrolling under it. Over the composer, top to bottom:
//! the cards (a question, a group's pause), the block of lines on the box (a folded question, the
//! queue: `kuvo_ui::OnBox`); then the box and its row, which says
//! the notices (#5103, #5449).

use gpui::{AnyElement, App, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, div, px};
use kuvo_ui::chat_list::ChatListState;
use kuvo_ui::menu::{ContextMenuArea, Menu};
use kuvo_ui::selection::{self, SelectionArea, SelectionState};
use kuvo_ui::theme::{ActiveTheme as _, space};

use crate::entries::COLUMN;

/// The composer and what's over it, floating over the foot of the transcript: `over` (each across
/// the column), then `composer` (the composer, or what takes its place, with its row under it,
/// which says the notices: #5449). `id` names the stack, whose wheel is its own (its text, its
/// queue), never the transcript's behind it.
pub fn dock(id: &'static str, list: &ChatListState, over: Vec<AnyElement>, composer: AnyElement, cx: &App) -> AnyElement {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .max_h_full()
        .flex()
        .flex_col()
        .items_center()
        .px(space::S6)
        .pb(space::S5)
        .child(list.floating())
        // (The row under the box is on the page's ground too: nothing shows through behind it.)
        .child(kuvo_ui::chat_list::composer_floor(space::S5 + super::ROW, cx))
        // (So is the stack itself: the transcript ends at its top edge, not round its corners.)
        .child(
            div()
                .id(id)
                .debug_selector(|| "composer-stack".into())
                .min_h_0()
                .occlude()
                .bg(cx.theme().colors.surface)
                .w_full()
                .max_w(px(COLUMN))
                .flex()
                .flex_col()
                // Keep the queue and composer at their natural heights. A card
                // can shrink to the remaining room and scroll its own body.
                .children(over)
                .child(composer),
        )
        .into_any_element()
}

/// The composer `composer` with `row` under it, as a docked composer is drawn.
pub(crate) fn with_row(composer: impl IntoElement, row: AnyElement) -> AnyElement {
    div().w_full().flex_none().flex().flex_col().child(composer).child(row).into_any_element()
}

/// A view whose transcript is selected in and copied from.
pub trait Transcript: Render + Sized {
    fn selection(&self) -> &SelectionState;
    fn copy(&mut self, action: &selection::Copy, window: &mut Window, cx: &mut Context<Self>);
    fn select_all(&mut self, action: &selection::SelectAll, window: &mut Window, cx: &mut Context<Self>);
    fn menu(view: &Entity<Self>, window: &mut Window, cx: &mut App) -> Entity<Menu>;
}

/// Tab and Shift-Tab move through a chat: its messages' lines and buttons, what it asks, and its
/// composer's. From the message being written only Shift-Tab does, to what's right over it: what
/// asks the person something (`cards`), else the line there. Tab is its own.
pub fn tab(composer: &Entity<super::Composer>, cards: &[Entity<crate::ask_card::AskCard>], event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut App) {
    if crate::ask_card::Beside::enter(event, cards, composer, window, cx) {
        return;
    }
    if event.keystroke.modifiers.shift || !gpui::Focusable::focus_handle(composer.read(cx), cx).is_focused(window) {
        kuvo_ui::tab_order::moves_focus(event, window, cx);
    }
}

/// The transcript: one selection over all its rows (drag, double and triple click, shift-click,
/// ⌘A and ⌘C, a right-click's Copy), Escape letting a finished selection go. `list` is its rows;
/// `scroll` moves them as a drag nears an edge.
pub fn transcript<V: Transcript>(menu_id: &'static str, selection: &SelectionState, focus: &FocusHandle, list: impl IntoElement, scroll: impl Fn(gpui::Pixels) + 'static, cx: &mut Context<V>) -> AnyElement {
    let area = SelectionArea::new(selection.clone(), focus.clone(), list).on_scroll(move |by, _, _| scroll(by));
    let view = cx.entity();
    div()
        .key_context(selection::CONTEXT)
        .track_focus(focus)
        .on_action(cx.listener(V::copy))
        .on_action(cx.listener(V::select_all))
        .on_key_down(cx.listener(|this: &mut V, event: &gpui::KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" && this.selection().is_finished() {
                this.selection().clear();
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .size_full()
        .child(ContextMenuArea::new(menu_id, area, move |window, cx| V::menu(&view, window, cx)).with_handle(selection.menu_handle()).fill())
        .into_any_element()
}
