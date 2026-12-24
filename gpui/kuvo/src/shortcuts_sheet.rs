//! Help › Keyboard Shortcuts: the app's own keymap over the window, a card for each place its
//! shortcuts work, with one search. Nothing here offers to change one: there's no keymap of your own.

use gpui::{AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Styled, Subscription, Window, div, px};
use kuvo_ui::{Empty, ListHeader, SearchField, TextField, TextFieldEvent, theme::space};

use crate::settings::{keyboard, shortcuts::{self, Shortcut}};

/// As tall as it gets: the same whatever is found, so typing moves nothing.
const HEIGHT: f32 = 600.;

pub struct ShortcutsSheet {
    all: Vec<Shortcut>,
    search: Entity<TextField>,
    focus: FocusHandle,
    take_focus: bool,
    _typed: Subscription,
}

/// It's to be put away (Esc, its close button, a click outside).
pub struct Closed;

impl EventEmitter<Closed> for ShortcutsSheet {}

impl Focusable for ShortcutsSheet {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ShortcutsSheet {
    /// All of them, or what `query` finds.
    pub fn new(query: &str, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame().placeholder("Search actions or keys");
            field.set_text(query.to_owned(), cx);
            field
        });
        let typed = cx.subscribe(&search, |this: &mut Self, _, event, cx| match event {
            // (Esc empties the search first, then puts the sheet away.)
            TextFieldEvent::Cancel if this.search.read(cx).text().is_empty() => cx.emit(Closed),
            TextFieldEvent::Cancel => this.search.update(cx, |field, cx| field.set_text("", cx)),
            _ => cx.notify(),
        });
        Self { all: shortcuts::read(cx), search, focus: cx.focus_handle(), take_focus: true, _typed: typed }
    }

    pub fn search_field(&self) -> &Entity<TextField> {
        &self.search
    }
}

impl Render for ShortcutsSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.take_focus) {
            window.focus(&self.search.focus_handle(cx), cx);
        }
        let typed = self.search.read(cx).text().trim().to_owned();
        let groups = keyboard::groups(&self.all, &typed.to_lowercase());
        let mut body = Vec::new();
        for (ix, group) in groups.into_iter().enumerate() {
            let count = group.rows.len();
            body.push(
                div()
                    .flex()
                    .flex_col()
                    .child(ListHeader::new(("shortcuts-group", ix), group.title).selector(format!("shortcuts-group-{ix}")).meta(group.words))
                    .children(group.rows.into_iter().enumerate().map(|(row_ix, row)| keyboard::line(row, row_ix == 0, row_ix + 1 == count, cx)))
                    .into_any_element(),
            );
        }
        if body.is_empty() {
            body.push(Empty::new("shortcuts-empty", format!("No shortcuts match “{typed}”.")).then("Try fewer words, or the keys themselves.").into_any_element());
        }
        let close = cx.entity().downgrade();
        let card = kuvo_ui::Modal::new("shortcuts-sheet", "Keyboard Shortcuts")
            .bars()
            .width(kuvo_ui::ModalWidth::Wide)
            .h(px(HEIGHT))
            .max_h_full()
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(Closed);
                    cx.stop_propagation();
                }
            }))
            .close("shortcuts-close", move |_, _, cx| {
                close.update(cx, |_, cx| cx.emit(Closed)).ok();
            })
            .under_title(div().pt(space::S2).child(SearchField::new("shortcuts-search", &self.search)))
            .children(body);
        crate::overlay::sheet("shortcuts-scrim", card, crate::overlay::closing(cx, |_: &mut Self, _, cx| cx.emit(Closed)), cx)
    }
}
