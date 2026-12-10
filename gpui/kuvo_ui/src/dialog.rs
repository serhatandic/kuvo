//! Dialogs: what holds the window until it's answered.
//!
//! - [`Modal`]: the frame every sheet and dialog is drawn in — its surface, its width, a title
//!   and the words under it, what it holds, and its buttons along the foot;
//! - [`ConfirmDialog`]: a question before something goes ahead, as a box words it (its title, what
//!   it comes to, the button that goes ahead), with Cancel and Escape.
//!
//! These draw the card. The app puts it over the window, on its dimmed backdrop, and closes it.
//!
//! A modal has two forms:
//!
//! - plain: its title, words, what it holds and its buttons in the card's padding, for a question
//!   or a short choice;
//! - with bars ([`Modal::bars`]): a title bar with × to close it, what it holds scrolling under
//!   it, and a footer bar over a line with a note at its start and its buttons at its end. For a
//!   form or a sheet that can grow taller than the window.
//!
//! (A dialog's parts follow the usual header, body and footer, with Kuvo's own spacing: 24 px in
//! from the card's edge, the title at the body's size, the footer's line only over the buttons,
//! as Settings' forms have them. The plain form keeps its title in the card's padding rather than
//! in a bar of its own, and its buttons at the foot's end with nothing under them.)

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, InteractiveElement, Interactivity, IntoElement, KeyDownEvent, ParentElement, Pixels,
    RenderOnce, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    popover::Raised as _,
    button::{Button, ButtonSize},
    icon::IconName,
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
    id: SharedString,
    base: Stateful<Div>,
    title: Option<AnyElement>,
    description: Option<AnyElement>,
    children: Vec<AnyElement>,
    footer: Vec<AnyElement>,
    footer_start: Option<AnyElement>,
    bars: bool,
    close: Option<(SharedString, OnClick)>,
    header_end: Vec<AnyElement>,
    under_title: Vec<AnyElement>,
    footer_top: Vec<AnyElement>,
    body_scroll: Option<ScrollHandle>,
}

impl Modal {
    /// A dialog, found by tests as `id`.
    pub fn new(id: impl Into<SharedString>) -> Self {
        let id: SharedString = id.into();
        let selector = id.to_string();
        let base = div().id(ElementId::Name(id.clone())).debug_selector(move || selector).w(ModalWidth::Small.pixels());
        Self {
            id,
            base,
            title: None,
            description: None,
            children: Vec::new(),
            footer: Vec::new(),
            footer_start: None,
            bars: false,
            close: None,
            header_end: Vec::new(),
            under_title: Vec::new(),
            footer_top: Vec::new(),
            body_scroll: None,
        }
    }

    /// The form with bars: a title bar, what it holds scrolling under it (found by tests as
    /// `{id}-body`), and a footer bar over a line. Give it a most height (`max_h`) so it scrolls.
    pub fn bars(mut self) -> Self {
        self.bars = true;
        self
    }

    /// × at the title bar's end, found by tests as `id`, and what it does (Escape is the asker's).
    pub fn close(mut self, id: impl Into<SharedString>, close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        let close: Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)> = Rc::new(close);
        self.close = Some((id.into(), close));
        self
    }

    /// In the title bar before its ×: another button (Expand), a mark.
    pub fn header_end(mut self, end: impl IntoElement) -> Self {
        self.header_end.push(end.into_any_element());
        self
    }

    /// Under the title and its words, before what it holds (who asked for it).
    pub fn under_title(mut self, under: impl IntoElement) -> Self {
        self.under_title.push(under.into_any_element());
        self
    }

    /// Where its scrolling body is, for an asker that brings a part of it into view.
    pub fn track_body_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.body_scroll = Some(handle.clone());
        self
    }

    /// In the footer bar, over its buttons (what was refused).
    pub fn footer_top(mut self, top: impl IntoElement) -> Self {
        self.footer_top.push(top.into_any_element());
        self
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
        if self.bars {
            let close = self.close.map(|(id, close)| {
                Button::icon_only(ElementId::Name(id), IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(move |event, window, cx| close(event, window, cx))
            });
            let has_footer = has_footer || !self.footer_top.is_empty();
            return self
                .base
                .max_w_full()
                .flex()
                .flex_col()
                .dialog_surface(cx)
                .text_color(c.text)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(space::S2)
                        .px(space::S6)
                        .pt(space::S6)
                        .pb(space::S3)
                        .child(div().flex_1().min_w_0().truncate().children(self.title))
                        .children(self.header_end)
                        .children(close),
                )
                // (Its words sit close under the title, as one heading.)
                .children(self.description.map(|d| div().flex_none().px(space::S6).mt(px(-6.)).pb(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(d)))
                .children(self.under_title.into_iter().map(|under| div().flex_none().px(space::S6).pb(space::S2).child(under)))
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("{}-body", self.id))))
                        .debug_selector({
                            let id = self.id.clone();
                            move || format!("{id}-body")
                        })
                        .when_some(self.body_scroll, |d, handle| d.track_scroll(&handle))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(space::S6)
                        .py(space::S2)
                        .flex()
                        .flex_col()
                        .gap(space::S4)
                        .children(self.children),
                )
                .when(has_footer, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_col()
                            .gap(space::S3)
                            .px(space::S6)
                            .pt(space::S3)
                            .pb(space::S6)
                            .border_t_1()
                            .border_color(c.border)
                            .children(self.footer_top)
                            // (Its start takes the room its buttons leave; they keep theirs.)
                            .child(div().flex().items_center().gap(space::S2).child(div().flex().flex_1().min_w_0().items_center().children(self.footer_start)).child(div().flex().flex_none().items_center().gap(space::S2).children(self.footer))),
                    )
                });
        }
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

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type OnAnswer = Rc<dyn Fn(&mut Window, &mut App)>;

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
    on_cancel: Option<OnAnswer>,
    on_confirm: Option<OnAnswer>,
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
