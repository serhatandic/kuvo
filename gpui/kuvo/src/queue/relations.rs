use gpui::{AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement, ParentElement, SharedString, Styled, div, px};
use kuvo_ui::{Button, ButtonSize, TextField, theme::space};

use super::QueueView;

const KINDS: [(&str, &str); 6] = [("related", "Related"), ("blocks", "Blocks"), ("blocked-by", "Blocked by"), ("duplicate-of", "Duplicate of"), ("parent-of", "Sub-item"), ("sub-of", "Parent")];

pub(super) struct Picker {
    field: Entity<TextField>,
    kind: &'static str,
    /// Where its list is scrolled: its last rows fade while there's more below.
    scroll: gpui::ScrollHandle,
    _observe: gpui::Subscription,
}

fn name(number: Option<u64>, title: &str) -> String {
    number.map_or_else(|| title.to_owned(), |number| format!("#{number} {title}"))
}

impl QueueView {
    /// Opens the item picker, to link one as `kind` (`parent-of` adds a sub-item).
    pub(super) fn show_relation_picker_as(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        let field = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Find an item"));
        self.wants_focus = Some(field.focus_handle(cx));
        self.relation_picker = Some(Picker { _observe: cx.observe(&field, |_, _, cx| cx.notify()), field, kind, scroll: gpui::ScrollHandle::new() });
        cx.notify();
    }

    /// Opens Link Item on the item shown, as its button does (shots).
    pub fn open_link_item(&mut self, cx: &mut Context<Self>) {
        self.show_relation_picker_as("related", cx);
    }

    fn close_relation_picker(&mut self, cx: &mut Context<Self>) {
        self.relation_picker = None;
        self.wants_focus = Some(self.focus.clone());
        cx.notify();
    }

    pub(super) fn set_relation(&mut self, other: String, kind: Option<&'static str>, cx: &mut Context<Self>) {
        let Some(item) = self.whole().map(|whole| whole.item.id.clone()) else { return };
        self.close_relation_picker(cx);
        let id = item.clone();
        self.change(&item, move |client| client.set_work_item_relation(&id, &other, kind), cx);
        self.rebuild(cx);
    }

    pub(super) fn relation_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.relation_picker.as_ref()?;
        let whole = self.whole()?;
        let query = picker.field.read(cx).text().trim().to_lowercase();
        let computer = whole.item.computer.as_ref().map(|computer| computer.key.as_str());
        let choices: Vec<_> = self.queue().into_iter().flat_map(|queue| &queue.items).filter(|item| {
            item.id != whole.item.id && item.handing.is_none()
                && item.computer.as_ref().map(|computer| computer.key.as_str()) == computer
                && name(item.number, &item.title).to_lowercase().contains(&query)
        }).take(50).map(|item| (item.id.clone(), name(item.number, &item.title))).collect();
        let choices = choices.into_iter().map(|(id, name)| {
            kuvo_ui::PickerItem::new(SharedString::from(format!("link-choice-{id}")), name).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(kind) = this.relation_picker.as_ref().map(|picker| picker.kind) {
                    this.set_relation(id.clone(), Some(kind), cx);
                }
            }))
        });
        let kinds = KINDS.iter().map(|&(kind, name)| {
            let button = Button::new(kind, name).size(ButtonSize::Small);
            let button = if kind == picker.kind { button.primary() } else { button.ghost() };
            button.on_click(cx.listener(move |this, _, _, cx| {
                if let Some(picker) = &mut this.relation_picker { picker.kind = kind; }
                cx.notify();
            }))
        });
        // (Where it stood on the page, under the title bar.)
        Some(crate::overlay::over_window(crate::overlay::backdrop("link-item-sheet", crate::overlay::closing(cx, |this: &mut Self, _, cx| this.close_relation_picker(cx)), cx)
            .flex().justify_center().items_start().pt(px(crate::title_bar::HEIGHT + 70.)).px(space::S5)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" { this.close_relation_picker(cx); }
            }))
            .child(
                kuvo_ui::Modal::new("link-item-card")
                    .occlude()
                    .w(px(500.))
                    .title(if picker.kind == "parent-of" { "Add Sub-item" } else { "Link Item" })
                    .close("close-link-item", cx.listener(|this, _, _, cx| this.close_relation_picker(cx)))
                    .child(div().flex().flex_wrap().gap(space::S1).children(kinds))
                    .child(
                        kuvo_ui::PickerList::new("link-item-results")
                            .inline()
                            .max_height(px(260.))
                            .search(kuvo_ui::SearchField::new("link-item-search", &picker.field))
                            .items(choices)
                            .track_scroll(&picker.scroll)
                            .empty("No matching items."),
                    ),
            )))
    }
}
