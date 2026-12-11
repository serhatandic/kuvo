//! A file card: a file an agent showed in a conversation, as one compact row in a card. Its mark
//! (a tag in the file kind's tint, or an icon), its name, one line under it, and its actions at the
//! end (Open, Preview).
//!
//! Its states, each a form of the same row so a file never jumps as it settles:
//!
//! - ready ([`FileCard::line`]): the card, its kind and size under its name;
//! - being checked ([`FileCard::checking`]): a spinner before its line, no actions yet;
//! - gone from the disk ([`FileCard::missing`]): a calm dashed tombstone on the sunken colour, its
//!   words quieter, a Missing chip, nothing to do;
//! - couldn't be read ([`FileCard::failed`]): sunken with a plain edge, why in the box's words,
//!   and Try Again where the box says it's worth it (as an action).
//!
//! The words are the box's and the screen's: this draws them.

use gpui::{AnyElement, App, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::{
    icon::{Icon, IconName, IconSize},
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

#[derive(Clone, Debug, PartialEq)]
enum State {
    Ready,
    Checking,
    Missing,
    Failed,
}

enum Mark {
    Tag(SharedString, Hsla),
    Icon(IconName),
}

/// One file, as a card.
#[derive(IntoElement)]
pub struct FileCard {
    id: ElementId,
    selector: Option<String>,
    name: SharedString,
    mark: Mark,
    line: Option<SharedString>,
    state: State,
    actions: Vec<AnyElement>,
    max_w: Option<Pixels>,
}

impl FileCard {
    /// A file found by tests as `id`, named `name`.
    pub fn new(id: impl Into<ElementId>, name: impl Into<SharedString>) -> Self {
        Self { id: id.into(), selector: None, name: name.into(), mark: Mark::Icon(IconName::File), line: None, state: State::Ready, actions: Vec::new(), max_w: None }
    }

    /// The debug selector tests find it by, when it isn't its id.
    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// Its kind as a short tag in a tile of the kind's tint ("PDF", "MD").
    pub fn tag(mut self, tag: impl Into<SharedString>, tint: Hsla) -> Self {
        self.mark = Mark::Tag(tag.into(), tint);
        self
    }

    /// An icon in its tile, where there's no kind to tag (a picture, a file that's gone).
    pub fn icon(mut self, icon: IconName) -> Self {
        self.mark = Mark::Icon(icon);
        self
    }

    /// The line under its name: its kind and size ("PDF · 1.2 MB").
    pub fn line(mut self, line: impl Into<SharedString>) -> Self {
        self.line = Some(line.into());
        self
    }

    /// Being checked: a spinner before its line.
    pub fn checking(mut self, line: impl Into<SharedString>) -> Self {
        self.line = Some(line.into());
        self.state = State::Checking;
        self
    }

    /// Gone from the disk: a dashed tombstone, `line` saying where it was.
    pub fn missing(mut self, line: impl Into<SharedString>) -> Self {
        self.line = Some(line.into());
        self.state = State::Missing;
        self
    }

    /// Couldn't be read: why, in the box's words. Give it Try Again as an action where the box
    /// says it's worth it.
    pub fn failed(mut self, why: impl Into<SharedString>) -> Self {
        self.line = Some(why.into());
        self.state = State::Failed;
        self
    }

    /// At its end: Open, Preview, Try Again.
    pub fn action(mut self, element: impl IntoElement) -> Self {
        self.actions.push(element.into_any_element());
        self
    }

    pub fn max_w(mut self, width: Pixels) -> Self {
        self.max_w = Some(width);
        self
    }
}

impl RenderOnce for FileCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.selector.unwrap_or_else(|| self.id.to_string());
        let spinner_id = SharedString::from(format!("{selector}-checking"));
        let settled = matches!(self.state, State::Ready | State::Checking);
        let mark = match self.mark {
            Mark::Tag(tag, tint) => div()
                .size(px(38.))
                .flex_none()
                .rounded(radius::NAV)
                .bg(tint.opacity(0.11))
                .border_1()
                .border_color(tint.opacity(0.24))
                .flex()
                .items_center()
                .justify_center()
                .text_ui(TypeSize::Caption)
                .medium()
                .text_color(tint)
                .child(tag),
            Mark::Icon(icon) => div()
                .size(px(if settled { 38. } else { 32. }))
                .flex_none()
                .rounded(radius::NAV)
                .bg(c.surface)
                .border_1()
                .border_color(c.border)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(IconSize::Nav).color(c.text_faint)),
        };
        let line = self.line.map(|line| {
            div()
                .flex()
                .items_center()
                .gap(space::S1)
                .min_w_0()
                .text_ui(TypeSize::Caption)
                .text_color(if settled { c.text_muted } else { c.text_faint })
                .when(self.state == State::Checking, |d| d.child(crate::small::spinner(spinner_id, IconSize::XSmall, c.text_faint)))
                .child(div().min_w_0().truncate().child(line))
        });
        let words = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(if settled { 1. } else { 0. }))
            .child(div().truncate().text_ui(TypeSize::Small).when_else(settled, |d| d.medium().text_color(c.text), |d| d.text_color(c.text_muted)).child(self.name))
            .children(line);
        let row = div()
            .debug_selector(move || selector)
            .w_full()
            .when_some(self.max_w, |d, w| d.max_w(w))
            .flex()
            .items_center()
            .px(space::S3)
            .py(space::S2)
            .child(mark)
            .child(words)
            .when(self.state == State::Missing, |d| d.child(crate::Chip::new("shown-file-missing", "Missing").pill().quiet()))
            .when(self.state != State::Checking && !self.actions.is_empty(), |d| d.child(div().flex().flex_none().items_center().gap(space::S1).children(self.actions)));
        match self.state {
            State::Ready | State::Checking => row.gap(space::S3).rounded(radius::POPOVER).bg(c.card).border_1().border_color(c.border),
            State::Missing => row.gap(space::S2).rounded(radius::POPOVER).bg(c.sunken).border_1().border_dashed().border_color(c.border_strong),
            State::Failed => row.gap(space::S2).rounded(radius::POPOVER).bg(c.sunken).border_1().border_color(c.border),
        }
    }
}
