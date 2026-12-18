//! A checklist's rows, as Chief's getting-started checklist draws them in its conversation (#135):
//! three marks (a dashed circle still to do, a spinner under way, a filled check done, its words
//! dimmed, never struck through). An agent's own to-do list is never drawn this way (#5750).

use std::rc::Rc;

use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px};
use kuvo_ui::{
    ActiveTheme, IconSize, OpensMark, StyledType, TextRow, TypeSize,
    menu::Tooltip,
    small::{check_mark, spinner},
    theme::{radius, space},
};

/// A row's height: every row the same, so a change redraws a list in place.
pub const ROW_HEIGHT: f32 = 28.;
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
    /// Quiet words after it ("Optional"), where it has any.
    pub aside: Option<String>,
}

/// What a click on an item still to do does: where it's done.
pub type Opens = Rc<dyn Fn(&mut Window, &mut App)>;

/// An item's mark.
pub fn mark(key: &str, state: State, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    match state {
        State::UnderWay => spinner(SharedString::from(format!("{key}-spin")), IconSize::Nav, c.text_muted).into_any_element(),
        State::Done => check_mark(true, px(MARK), c.text_faint, c.surface).into_any_element(),
        State::ToDo => check_mark(false, px(MARK), c.text_faint, c.surface).into_any_element(),
    }
}

/// Each of `items` as its row: its mark, its words (dimmed once done) and what's quiet after them.
/// `opens(n)`: where item `n` is done, for one still to do (a click goes there, a › says so). `key`
/// names them for tests (`<key>-item-<n>`, and `<key>-item-<n>-<state>`). A truncated one shows
/// whole on hover.
pub fn rows(key: &str, items: &[Item], opens: impl Fn(usize) -> Option<Opens>, cx: &App) -> Vec<AnyElement> {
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
            let opens = (item.state == State::ToDo).then(|| opens(n)).flatten();
            let mut row = TextRow::truncated(SharedString::from(id.clone()), item.words.clone())
                .fill()
                .debug_selector(id.clone())
                .gap(space::S2)
                .text_size(TypeSize::Small)
                .text_color(color)
                .leading_slot(px(16.), mark(&id, item.state, cx));
            if let Some(aside) = &item.aside {
                row = row.trailing(div().text_ui(TypeSize::Small).text_color(c.text_faint).child(aside.clone()));
            }
            if opens.is_some() {
                row = row.trailing(OpensMark::new());
            }
            let state = format!("{id}-{}", match item.state { State::ToDo => "toDo", State::UnderWay => "underWay", State::Done => "done" });
            let hover = c.hover;
            let row = row.into_div(cx)
                .flex_none()
                .h(px(ROW_HEIGHT))
                .px(space::S2)
                .rounded(radius::NAV)
                .tooltip(move |_, cx| Tooltip::new(full.clone()).build(cx));
            let row = match opens {
                Some(opens) => row.cursor_pointer().hover(move |d| d.bg(hover)).on_click(move |_, window, cx| opens(window, cx)),
                None => row,
            };
            div().debug_selector(move || state).child(row).into_any_element()
        })
        .collect()
}
