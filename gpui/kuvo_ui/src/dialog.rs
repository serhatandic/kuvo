//! Dialogs: what holds the window until it's answered.
//!
//! - [`Modal`]: the frame every sheet and dialog is drawn in — its surface, its width, a title
//!   and the words under it, what it holds, and its buttons along the foot;
//! - [`ConfirmDialog`]: a question before something goes ahead, as a box words it (its title, what
//!   it comes to, the button that goes ahead), with Cancel and Escape.
//!
//! These draw the card. The app puts it over the window, on its dimmed backdrop, and closes it.
//!
//! (A dialog's parts follow the usual header, body and footer, with Kuvo's own spacing: the title
//! sits in the card's padding rather than in a bar of its own, and the buttons stand at the foot's
//! end with nothing under them, as Settings has them.)

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, InteractiveElement, Interactivity, IntoElement, KeyDownEvent, ParentElement, Pixels,
    RenderOnce, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    popover::Raised as _,
    button::Button,
    theme::{ActiveTheme, StyledType, TypeSize, space},
};

/// How wide a dialog is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModalWidth {
    /// A question or a name (400 px).
    #[default]
    Small,
    /// A choice with a few lines (440 px).
    Medium,
    /// A list or a form (480 px).
    Large,
    /// A page's worth (560 px).
    Wide,
}

impl ModalWidth {
    pub fn pixels(self) -> Pixels {
        match self {
            ModalWidth::Small => px(400.),
            ModalWidth::Medium => px(440.),
            ModalWidth::Large => px(480.),
            ModalWidth::Wide => px(560.),
        }
    }
}

/// A dialog's frame. It's an element of its own: put a key context, focus, Escape and actions on
/// it as on a `div`, and its width or padding too where one needs its own.
#[derive(IntoElement)]
pub struct Modal {
    base: Stateful<Div>,
    title: Option<AnyElement>,
    description: Option<AnyElement>,
    children: Vec<AnyElement>,
    footer: Vec<AnyElement>,
    footer_start: Option<AnyElement>,
}

impl Modal {
    /// A dialog, found by tests as `id`.
    pub fn new(id: impl Into<SharedString>) -> Self {
        let id: SharedString = id.into();
        let selector = id.to_string();
        let base = div().id(ElementId::Name(id)).debug_selector(move || selector).w(ModalWidth::Small.pixels());
        Self { base, title: None, description: None, children: Vec::new(), footer: Vec::new(), footer_start: None }
    }

    pub fn width(mut self, width: ModalWidth) -> Self {
        self.base = self.base.w(width.pixels());
        self
    }

    /// Its title, at the top.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(div().text_ui(TypeSize::Body).medium().child(title.into()).into_any_element());
        self
    }

    /// A title drawn by the asker (with a mark beside it, say).
    pub fn title_element(mut self, title: impl IntoElement) -> Self {
        self.title = Some(title.into_any_element());
        self
    }

    /// The words under its title, quieter.
    pub fn description(mut self, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        self.description = (!words.is_empty()).then(|| div().text_ui(TypeSize::Small).child(words).into_any_element());
        self
    }

    /// Words under its title drawn by the asker (a folder on a line of its own, say).
    pub fn description_element(mut self, words: impl IntoElement) -> Self {
        self.description = Some(words.into_any_element());
        self
    }

    /// A button at the foot's end. The last one given is the one that goes ahead.
    pub fn button(mut self, button: impl IntoElement) -> Self {
        self.footer.push(button.into_any_element());
        self
    }

    /// Something at the foot's start, apart from its buttons (New Folder…, a note).
    pub fn footer_start(mut self, start: impl IntoElement) -> Self {
        self.footer_start = Some(start.into_any_element());
        self
    }
}

impl ParentElement for Modal {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements)
    }
}

impl Styled for Modal {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Modal {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for Modal {}

impl RenderOnce for Modal {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let has_footer = !self.footer.is_empty() || self.footer_start.is_some();
        self.base
            .max_w_full()
            .flex()
            .flex_col()
            .gap(space::S3)
            .p(space::S6)
            .dialog_surface(cx)
            .text_color(c.text)
            .children(self.title)
            .children(self.description.map(|d| div().text_color(c.text_muted).child(d)))
            .children(self.children)
            .when(has_footer, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(space::S2)
                        .pt(space::S2)
                        .children(self.footer_start)
                        .child(div().flex_1())
                        .children(self.footer),
                )
            })
    }
}

type OnClick = Rc<dyn Fn(&mut Window, &mut App)>;

/// A question before something goes ahead: its title, what it comes to, sometimes a choice of its
/// own (a checkbox the box offers), then Cancel and the button that goes ahead — red unless
/// [`ConfirmDialog::calm`], when what goes ahead destroys nothing. Escape cancels.
#[derive(IntoElement)]
pub struct ConfirmDialog {
    id: SharedString,
    cancel_id: SharedString,
    go_id: SharedString,
    title: SharedString,
    message: Option<AnyElement>,
    choice: Option<AnyElement>,
    label: SharedString,
    calm: bool,
    width: ModalWidth,
    focus: Option<FocusHandle>,
    on_cancel: Option<OnClick>,
    on_confirm: Option<OnClick>,
}

impl ConfirmDialog {
    /// A confirm found by tests as `id`, its buttons as `confirm-cancel` and `confirm-go` unless
    /// [`ConfirmDialog::button_ids`] says otherwise.
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>, confirm: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            cancel_id: "confirm-cancel".into(),
            go_id: "confirm-go".into(),
            title: title.into(),
            message: None,
            choice: None,
            label: confirm.into(),
            calm: false,
            width: ModalWidth::Small,
            focus: None,
            on_cancel: None,
            on_confirm: None,
        }
    }

    /// What it comes to, under the question.
    pub fn message(mut self, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        self.message = Some(div().child(words).into_any_element());
        self
    }

    /// What it comes to, drawn by the asker (a folder on a line of its own).
    pub fn message_element(mut self, message: impl IntoElement) -> Self {
        self.message = Some(message.into_any_element());
        self
    }

    /// A choice of its own between what it comes to and its buttons.
    pub fn choice(mut self, choice: impl IntoElement) -> Self {
        self.choice = Some(choice.into_any_element());
        self
    }

    /// What goes ahead destroys nothing: its button is the primary one, not red.
    pub fn calm(mut self, calm: bool) -> Self {
        self.calm = calm;
        self
    }

    pub fn width(mut self, width: ModalWidth) -> Self {
        self.width = width;
        self
    }

    /// The ids tests find its Cancel and go-ahead buttons by.
    pub fn button_ids(mut self, cancel: impl Into<SharedString>, go: impl Into<SharedString>) -> Self {
        self.cancel_id = cancel.into();
        self.go_id = go.into();
        self
    }

    /// The focus it takes while it's open, so Escape reaches it.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    /// Cancel, and Escape.
    pub fn on_cancel(mut self, cancel: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(cancel));
        self
    }

    pub fn on_confirm(mut self, go: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_confirm = Some(Rc::new(go));
        self
    }
}

impl RenderOnce for ConfirmDialog {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (cancel, escape, go) = (self.on_cancel.clone(), self.on_cancel, self.on_confirm);
        let go_button = Button::new(ElementId::Name(self.go_id), self.label);
        let go_button = if self.calm { go_button.primary() } else { go_button.destructive() };
        Modal::new(self.id)
            .width(self.width)
            .when_some(self.focus, |d, focus| d.track_focus(&focus))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Some(escape) = &escape {
                        cx.stop_propagation();
                        escape(window, cx);
                    }
            })
            .title(self.title)
            .children(self.message.map(|m| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(m)))
            .children(self.choice)
            .button(Button::new(ElementId::Name(self.cancel_id), "Cancel").on_click(move |_: &ClickEvent, window, cx| {
                if let Some(cancel) = &cancel {
                    cancel(window, cx);
                }
            }))
            .button(go_button.on_click(move |_: &ClickEvent, window, cx| {
                if let Some(go) = &go {
                    go(window, cx);
                }
            }))
    }
}
