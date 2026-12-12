//! New Folder… in a folder chooser (Settings', Create Project's, the first run's): a name typed in
//! place, over the folders listed, and why the computer didn't make it, right under it. The chooser
//! asks the computer whose folders it shows (`BoxClient::make_folder`) and opens what it made.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, Focusable as _, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    text_field::{TextField, TextFieldEvent},
    theme::space,
};

/// A chooser that makes folders.
pub(crate) trait MakesFolders: Sized + 'static {
    fn new_folder(&mut self) -> &mut Option<NewFolder>;

    /// Asks the computer for the folder named, in the one shown.
    fn make_new_folder(&mut self, cx: &mut Context<Self>);

    /// Given up: Escape in the name, or its Cancel. The folder shown stays.
    fn close_new_folder(&mut self, cx: &mut Context<Self>) {
        *self.new_folder() = None;
        cx.notify();
    }
}

/// The name being typed, and how it went.
pub(crate) struct NewFolder {
    field: Entity<TextField>,
    focus: bool,
    making: bool,
    problem: Option<String>,
    _events: Subscription,
}

impl NewFolder {
    pub(crate) fn new<V: MakesFolders>(cx: &mut Context<V>) -> Self {
        let field = cx.new(|cx| TextField::new(cx).placeholder("Folder name"));
        let events = cx.subscribe(&field, |this: &mut V, _, event: &TextFieldEvent, cx| {
            match event {
                TextFieldEvent::Submit(_) => this.make_new_folder(cx),
                TextFieldEvent::Cancel => this.close_new_folder(cx),
                TextFieldEvent::Changed => {
                    if let Some(new) = this.new_folder() {
                        new.problem = None;
                    }
                }
            }
            cx.notify();
        });
        Self { field, focus: true, making: false, problem: None, _events: events }
    }

    pub(crate) fn field(&self) -> &Entity<TextField> {
        &self.field
    }

    /// Which one this is: an answer for one given up since is dropped.
    pub(crate) fn id(&self) -> EntityId {
        self.field.entity_id()
    }

    /// The name to ask the computer for, now on its way; none while one is, or with none typed.
    pub(crate) fn ask(&mut self, cx: &App) -> Option<String> {
        let name = self.field.read(cx).text().to_owned();
        if self.making || name.trim().is_empty() {
            return None;
        }
        self.making = true;
        self.problem = None;
        Some(name)
    }

    /// The computer didn't make it: why, in its words, and the name to change.
    pub(crate) fn refused(&mut self, why: String) {
        self.making = false;
        self.problem = Some(why);
        self.focus = true;
    }

    /// Its row; `id` starts each of its parts' ids.
    pub(crate) fn row<V: MakesFolders>(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<V>) -> AnyElement {
        if std::mem::take(&mut self.focus) {
            window.focus(&self.field.focus_handle(cx), cx);
        }
        let c = cx.theme().colors.clone();
        let blank = self.field.read(cx).text().trim().is_empty();
        let part = |name: &str| SharedString::from(format!("{id}-{name}"));
        div()
            .debug_selector(move || id.into())
            .flex()
            .flex_none()
            .flex_col()
            .gap(space::S1)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
                    .child(div().flex_1().min_w_0().debug_selector(move || format!("{id}-name")).child(self.field.clone()))
                    .child(Button::new(part("cancel"), "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.close_new_folder(cx))))
                    .child(
                        Button::new(part("make"), if self.making { "Making…" } else { "Make Folder" })
                            .primary()
                            .size(ButtonSize::Small)
                            .disabled(blank || self.making)
                            .on_click(cx.listener(|this, _, _, cx| this.make_new_folder(cx))),
                    ),
            )
            .when_some(self.problem.clone(), |d, problem| {
                d.child(div().debug_selector(move || format!("{id}-problem")).pl(px(22.)).text_ui(TypeSize::Small).text_color(c.danger).child(problem))
            })
            .into_any_element()
    }
}
