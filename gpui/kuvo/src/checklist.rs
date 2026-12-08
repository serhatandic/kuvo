//! A checklist's rows, as Chief's getting-started checklist draws them in its conversation (#135):
//! three marks (a dashed circle still to do, a spinner under way, a filled check done, its words
//! dimmed, never struck through). An agent's own to-do list is never drawn this way (#5750).

use gpui::{AnyElement, App, IntoElement, SharedString, StatefulInteractiveElement, Styled, px};
use kuvo_ui::{
    ActiveTheme, IconSize, TextRow, TypeSize,
    menu::Tooltip,
    small::{check_mark, spinner},
    theme::space,
};

/// A row's height: every row the same, so a change redraws a list in place.
pub const ROW_HEIGHT: f32 = 24.;
/// The marks' size, in the 16 px slot the transcript's steps lead with.
const MARK: f32 = 14.;

/// Where an item stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    ToDo,
    UnderWay,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub words: String,
    pub state: State,
}

/// An item's mark.
pub fn mark(key: &str, state: State, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    match state {
        State::UnderWay => spinner(SharedString::from(format!("{key}-spin")), IconSize::Nav, c.text_muted).into_any_element(),
        State::Done => check_mark(true, px(MARK), c.text_faint, c.surface).into_any_element(),
        State::ToDo => check_mark(false, px(MARK), c.text_faint, c.surface).into_any_element(),
    }
}

/// Each of `items` as its row: its mark and its words (dimmed once done). `key` names them for
/// tests (`<key>-item-<n>`). A truncated one shows whole on hover.
pub fn rows(key: &str, items: &[Item], cx: &App) -> Vec<AnyElement> {
    let c = &cx.theme().colors;
    items
        .iter()
        .enumerate()
        .map(|(n, item)| {
            let id = format!("{key}-item-{n}");
            let color = match item.state {
                State::UnderWay => c.text,
                State::Done => c.text_faint,
                State::ToDo => c.text_muted,
            };
            let full: SharedString = item.words.clone().into();
            TextRow::truncated(SharedString::from(id.clone()), item.words.clone())
                .hug()
                .debug_selector(id.clone())
                .gap(space::S2)
                .text_size(TypeSize::Small)
                .text_color(color)
                .leading_slot(px(16.), mark(&id, item.state, cx))
                .into_div(cx)
                .flex_none()
                .h(px(ROW_HEIGHT))
                .tooltip(move |_, cx| Tooltip::new(full.clone()).build(cx))
                .into_any_element()
        })
        .collect()
}
