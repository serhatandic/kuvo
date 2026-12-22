//! Dialogs: what holds the window until it's answered.
//!
//! - [`Modal`]: the frame every sheet and dialog is drawn in — its surface, its width, a title
//!   and the words under it, what it holds, and its buttons along the foot;
//! - [`ConfirmDialog`]: a question before something goes ahead, as a box words it (its title, what
//!   it comes to, the button that goes ahead), with Cancel and Escape.
//! - [`InlineConfirm`]: the same question asked in place, in a panel's foot, where a dialog over
//!   the window would take it away from the list it's about.
//!
//! These draw the card. The app puts it over the window, on its dimmed backdrop, and closes it.
//!
//! A modal has two forms:
//!
//! - plain: its title, words, what it holds and its buttons in the card's padding, for a question
//!   or a short choice;
//! - with bars ([`Modal::bars`]): a title bar, what it holds scrolling under it, and a footer bar over a line with a note at its start and its buttons at its end. For a
//!   form or a sheet that can grow taller than the window.
//!
//! Every dialog has a title, from the moment it opens: [`Modal::new`] takes it, so one that's still
//! reading or couldn't be read is named too. It has one way to close it: its Cancel (Close, Done)
//! where it has buttons, else an × beside the title ([`Modal::close`]). What came of pressing one of
//! its buttons is said over them ([`Modal::footer_top`], with an [`crate::AnswerLine`]).
//!
//! Its title can have a small mark before it ([`Modal::title_mark`]: the service it signs in to). A sheet about one thing (an app, a skill, an
//! agent) has the title bar's large form, its head ([`Modal::head`]): the thing's tile, its name,
//! what it is and a fainter detail beside it, once, in place of a title over a repeat of it.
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
    theme::{ActiveTheme, StyledType, TextRole, TypeSize, space},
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
    title: DrawnTitle,
    title_text: SharedString,
    description: Option<AnyElement>,
    children: Vec<AnyElement>,
    footer: Vec<AnyElement>,
    footer_start: Option<AnyElement>,
    bars: bool,
    close: Option<(SharedString, OnClick)>,
    close_off: bool,
    close_beside: bool,
    header_end: Vec<AnyElement>,
    under_title: Vec<AnyElement>,
    footer_top: Vec<AnyElement>,
    body_scroll: Option<ScrollHandle>,
    title_mark: Option<AnyElement>,
    head: Option<AnyElement>,
    title_detail: Option<SharedString>,
    title_selector: Option<SharedString>,
    unread: Option<AnyElement>,
}

/// Where a dialog's title is drawn.
enum DrawnTitle {
    /// At its top, as words.
    Words,
    /// At its top, by the asker.
    Element(AnyElement),
    /// In what it holds.
    Inside,
}

impl Modal {
    /// A dialog, found by tests as `id`, and its title: what it's about, also while that's still
    /// being read (the pressed row's name, say).
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        let (id, title): (SharedString, SharedString) = (id.into(), title.into());
        debug_assert!(!title.trim().is_empty(), "the dialog {id} has no title");
        let selector = id.to_string();
        let base = div().id(ElementId::Name(id.clone())).debug_selector(move || selector).w(ModalWidth::Small.pixels());
        Self {
            id,
            base,
            title: DrawnTitle::Words,
            title_text: title,
            description: None,
            children: Vec::new(),
            footer: Vec::new(),
            footer_start: None,
            bars: false,
            close: None,
            close_off: false,
            close_beside: false,
            header_end: Vec::new(),
            under_title: Vec::new(),
            footer_top: Vec::new(),
            body_scroll: None,
            title_mark: None,
            head: None,
            title_detail: None,
            title_selector: None,
            unread: None,
        }
    }

    /// The form with bars: a title bar, what it holds scrolling under it (found by tests as
    /// `{id}-body`), and a footer bar over a line. Give it a most height (`max_h`) so it scrolls.
    pub fn bars(mut self) -> Self {
        self.bars = true;
        self
    }

    /// × at the title's end, found by tests as `id`, and what it does (Escape is the asker's). Only
    /// for a dialog without buttons: one with any is closed by its Cancel, and never shows it.
    pub fn close(mut self, id: impl Into<SharedString>, close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        let close: Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)> = Rc::new(close);
        self.close = Some((id.into(), close));
        self
    }

    /// Keeps its × beside its buttons. Only for Marketplace's sheets, until its pages take their
    /// place: some of them have no other way out (`dialog_titles` lists who may).
    pub fn close_beside_buttons(mut self) -> Self {
        self.close_beside = true;
        self
    }

    /// Its × can't close it now (what it holds is being saved).
    pub fn close_off(mut self, off: bool) -> Self {
        self.close_off = off;
        self
    }

    /// At the title's end: another button (Expand), a mark.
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

    /// What it holds isn't read yet, or couldn't be: `instead` ([`crate::LoadingLabel`],
    /// [`crate::CouldntLoad`]) in the middle of the room it takes, which is kept unseen, so the
    /// dialog has its height from the start.
    pub fn unread(mut self, instead: impl IntoElement) -> Self {
        self.unread = Some(instead.into_any_element());
        self
    }

    /// Over its buttons: what was refused, or a held [`crate::AnswerLine`] for what came of them.
    pub fn footer_top(mut self, top: impl IntoElement) -> Self {
        self.footer_top.push(top.into_any_element());
        self
    }

    pub fn width(mut self, width: ModalWidth) -> Self {
        self.base = self.base.w(width.pixels());
        self
    }

    /// Its title at the top drawn by the asker (with a mark or a version beside it, say).
    pub fn title_element(mut self, title: impl IntoElement) -> Self {
        self.title = DrawnTitle::Element(title.into_any_element());
        self
    }

    /// What it holds draws its title itself, in the middle of it (a checkout's).
    pub fn title_inside(mut self) -> Self {
        self.title = DrawnTitle::Inside;
        self
    }

    /// A small mark before its title: the service it's about.
    pub fn title_mark(mut self, mark: impl IntoElement) -> Self {
        self.title_mark = Some(mark.into_any_element());
        self
    }

    /// The title's large form, for a sheet about one thing (or one outcome): its tile at the start
    /// (sized by the caller: 44 px with bars, 36 px plain), and beside it the title, the words
    /// under it ([`Modal::description`]) and a fainter detail ([`Modal::title_detail`]). It takes
    /// the place of a [`Modal::title_mark`].
    pub fn head(mut self, tile: impl IntoElement) -> Self {
        self.head = Some(tile.into_any_element());
        self
    }

    /// In the head, under its words, faintest: where it's from, the computer it's on.
    pub fn title_detail(mut self, detail: impl Into<SharedString>) -> Self {
        let detail: SharedString = detail.into();
        self.title_detail = (!detail.is_empty()).then_some(detail);
        self
    }

    /// The debug selector of its title, for a test that reads it.
    pub fn title_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.title_selector = Some(selector.into());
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
    fn render(mut self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if let Some(instead) = self.unread.take() {
            let room = div().flex().flex_col().gap(if self.bars { space::S4 } else { space::S3 }).invisible().children(std::mem::take(&mut self.children));
            let instead = div().absolute().inset_0().flex().flex_col().items_center().justify_center().child(instead);
            self.children.push(div().relative().flex_none().child(room).child(instead).into_any_element());
        }
        let has_footer = !self.footer.is_empty() || self.footer_start.is_some();
        let close_off = self.close_off;
        // (One way to close it: its buttons', where it has any.)
        let close = self.close.filter(|_| self.footer.is_empty() || self.close_beside).map(|(id, close)| {
            Button::icon_only(ElementId::Name(id), IconName::Close, "Close").ghost().size(ButtonSize::Small).disabled(close_off).on_click(move |event, window, cx| close(event, window, cx))
        });
        // (A head's title a step over a plain one's, as a sidebar's heading is over its rows.)
        let headed = self.head.is_some();
        let title = match self.title {
            DrawnTitle::Words if headed => Some(div().text_role(TextRole::PaneTitle).child(self.title_text).into_any_element()),
            DrawnTitle::Words => Some(div().text_ui(TypeSize::Body).medium().child(self.title_text).into_any_element()),
            DrawnTitle::Element(title) => Some(title),
            DrawnTitle::Inside => None,
        };
        let title = title.map(|title| match self.title_selector {
            Some(selector) => div().debug_selector(move || selector.to_string()).child(title).into_any_element(),
            None => title,
        });
        if self.bars {
            let has_footer = has_footer || !self.footer_top.is_empty();
            // The head: the tile, and beside it its title, its words and a fainter detail.
            let (title_bar, description) = match self.head {
                Some(tile) => {
                    let words = div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(title)
                        .children(self.description.map(|d| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(d)))
                        .children(self.title_detail.map(|detail| div().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(detail)));
                    (div().flex().flex_none().items_center().gap(space::S3).px(space::S6).pt(space::S6).pb(space::S4).child(div().flex_none().child(tile)).child(words), None)
                }
                None => (
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(space::S2)
                        .px(space::S6)
                        .pt(space::S6)
                        .pb(space::S3)
                        .children(self.title_mark.map(|mark| div().flex_none().flex().items_center().child(mark)))
                        .child(div().flex_1().min_w_0().truncate().children(title)),
                    self.description,
                ),
            };
            return self
                .base
                .max_w_full()
                .flex()
                .flex_col()
                .dialog_surface(cx)
                .text_color(c.text)
                .child(title_bar.children(self.header_end).children(close))
                // (Its words sit close under the title, as one heading.)
                .children(description.map(|d| div().flex_none().px(space::S6).mt(px(-6.)).pb(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(d)))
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
                    d.child(crate::Divider::horizontal().mx(space::S6)).child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_col()
                            .gap(space::S3)
                            .px(space::S6)
                            .pt(space::S3)
                            .pb(space::S6)
                            .children(self.footer_top)
                            // (Its start takes the room its buttons leave; they keep theirs.)
                            .child(div().flex().items_center().gap(space::S2).child(div().flex().flex_1().min_w_0().items_center().children(self.footer_start)).child(div().flex().flex_none().items_center().gap(space::S2).children(self.footer))),
                    )
                });
        }
        // (The head: the tile, and its title and words beside it.)
        let (title, description) = match self.head {
            Some(tile) => {
                let words = div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .children(title)
                    .children(self.description.map(|d| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(d)))
                    .children(self.title_detail.map(|detail| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(detail)));
                (Some(div().flex().items_start().gap(space::S3).child(div().flex_none().child(tile)).child(words).into_any_element()), None)
            }
            None => (title, self.description),
        };
        // (A mark, an × or a button beside it: the title in a row of its own.)
        let title = if self.title_mark.is_some() || close.is_some() || !self.header_end.is_empty() {
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .children(self.title_mark.map(|mark| div().flex_none().flex().items_center().child(mark)))
                    .child(div().flex_1().min_w_0().children(title))
                    .children(self.header_end)
                    .children(close)
                    .into_any_element(),
            )
        } else {
            title
        };
        self.base
            .max_w_full()
            .flex()
            .flex_col()
            .gap(space::S3)
            .p(space::S6)
            .dialog_surface(cx)
            .text_color(c.text)
            .children(title)
            .children(description.map(|d| div().text_color(c.text_muted).child(d)))
            .children(self.children)
            .children(self.footer_top)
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
        Modal::new(self.id, self.title)
            .width(self.width)
            .when_some(self.focus, |d, focus| d.track_focus(&focus))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    && let Some(escape) = &escape {
                        cx.stop_propagation();
                        escape(window, cx);
                    }
            })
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

/// A question asked in place, in the foot of a narrow panel (a file's discard in Changes): a
/// warning mark and its title, what it comes to, then Cancel and the button that goes ahead, red
/// unless [`InlineConfirm::calm`]. It sits on the raised surface over a line, in the place of what
/// the foot had; Escape is its owner's, as the panel has the keyboard.
#[derive(IntoElement)]
pub struct InlineConfirm {
    id: SharedString,
    cancel_id: SharedString,
    go_id: SharedString,
    title: SharedString,
    message: Option<SharedString>,
    label: SharedString,
    calm: bool,
    on_cancel: Option<OnAnswer>,
    on_confirm: Option<OnAnswer>,
}

impl InlineConfirm {
    /// A confirm found by tests as `id`, its buttons as `confirm-cancel` and `confirm-go` unless
    /// [`InlineConfirm::button_ids`] says otherwise.
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>, confirm: impl Into<SharedString>) -> Self {
        Self { id: id.into(), cancel_id: "confirm-cancel".into(), go_id: "confirm-go".into(), title: title.into(), message: None, label: confirm.into(), calm: false, on_cancel: None, on_confirm: None }
    }

    /// What it comes to, under the question.
    pub fn message(mut self, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        self.message = (!words.is_empty()).then_some(words);
        self
    }

    /// What goes ahead can be undone: its button is the primary one, not red.
    pub fn calm(mut self, calm: bool) -> Self {
        self.calm = calm;
        self
    }

    pub fn button_ids(mut self, cancel: impl Into<SharedString>, go: impl Into<SharedString>) -> Self {
        self.cancel_id = cancel.into();
        self.go_id = go.into();
        self
    }

    pub fn on_cancel(mut self, cancel: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_cancel = Some(Rc::new(cancel));
        self
    }

    pub fn on_confirm(mut self, go: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_confirm = Some(Rc::new(go));
        self
    }
}

impl RenderOnce for InlineConfirm {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let (cancel, go) = (self.on_cancel, self.on_confirm);
        let go_button = Button::new(ElementId::Name(self.go_id), self.label).size(ButtonSize::Small);
        let go_button = if self.calm { go_button.primary() } else { go_button.destructive() };
        let selector = self.id.clone();
        div()
            .id(ElementId::Name(self.id))
            .debug_selector(move || selector.to_string())
            .flex()
            .flex_col()
            .flex_none()
            .gap(space::S2)
            .p(space::S4)
            .relative()
            .child(crate::Divider::row_edge(space::S4).top_0())
            .bg(c.elevated)
            .text_color(c.text)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(crate::icon::Icon::new(IconName::Warning).size(crate::icon::IconSize::Nav).color(c.warning))
                    .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).medium().child(self.title)),
            )
            .children(self.message.map(|words| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(words)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(space::S2)
                    .child(Button::new(ElementId::Name(self.cancel_id), "Cancel").size(ButtonSize::Small).on_click(move |_: &ClickEvent, window, cx| {
                        if let Some(cancel) = &cancel {
                            cancel(window, cx);
                        }
                    }))
                    .child(go_button.on_click(move |_: &ClickEvent, window, cx| {
                        if let Some(go) = &go {
                            go(window, cx);
                        }
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, size};

    use super::*;
    use crate::theme::{Appearance, Theme};

    struct Dialog {
        bars: bool,
        buttons: bool,
        unread: bool,
    }

    impl Render for Dialog {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let dialog = Modal::new("dialog", "Send Feedback").close("dialog-x", |_, _, _| {}).title_selector("dialog-title");
            let dialog = if self.bars { dialog.bars() } else { dialog };
            let dialog = dialog.child(div().h(px(90.))).child(div().h(px(40.)));
            let dialog = if self.unread { dialog.unread(div().debug_selector(|| "instead".into()).size(px(20.))) } else { dialog };
            div().size_full().child(if self.buttons { dialog.button(Button::new("dialog-cancel", "Cancel")) } else { dialog })
        }
    }

    #[gpui::test]
    fn a_dialog_has_its_title_and_one_way_to_close_it(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(Appearance::Light, cx));
        let (dialog, cx) = cx.add_window_view(|_, _| Dialog { bars: false, buttons: false, unread: false });
        cx.simulate_resize(size(px(700.), px(400.)));
        for (bars, buttons) in [(false, false), (false, true), (true, false), (true, true)] {
            dialog.update(cx, |dialog, cx| {
                *dialog = Dialog { bars, buttons, unread: false };
                cx.notify();
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("dialog-title").is_some());
            assert_eq!((cx.debug_bounds("dialog-x").is_some(), cx.debug_bounds("dialog-cancel").is_some()), (!buttons, buttons), "bars: {bars}");
        }
    }

    #[gpui::test]
    fn a_dialog_still_read_is_as_tall_as_what_it_will_hold(cx: &mut TestAppContext) {
        cx.update(|cx| Theme::init(Appearance::Light, cx));
        let (dialog, cx) = cx.add_window_view(|_, _| Dialog { bars: false, buttons: true, unread: true });
        cx.simulate_resize(size(px(700.), px(400.)));
        for bars in [false, true] {
            let mut turn = |unread| {
                dialog.update(cx, |dialog, cx| {
                    *dialog = Dialog { bars, buttons: true, unread };
                    cx.notify();
                });
                cx.run_until_parked();
                (cx.debug_bounds("dialog").unwrap(), cx.debug_bounds("instead"))
            };
            let (unread, instead) = turn(true);
            assert_eq!(turn(false), (unread, None), "bars: {bars}");
            assert!(instead.is_some_and(|instead| unread.contains(&instead.center())));
        }
    }
}
