//! The picture viewer's chrome: floating pills over the picture, dark in every theme (the theme's
//! `viewer` colours), so a picture's own colours are never judged against a light frame.
//!
//! - [`ViewerPill::bar`]: a 34 px pill holding words and buttons (the picture's name, its
//!   actions as [`crate::ButtonStyle::OverlayGhost`] buttons);
//! - [`ViewerPill::tag`]: a small tag inside a bar (where the picture came from);
//! - [`ViewerPill::caption`]: a caption laid under the picture, one line;
//! - [`ViewerPill::said`]: one line said over the picture, in a tone (a save that failed).
//!
//! Its own buttons (Close, Previous and Next) are [`crate::ButtonStyle::Overlay`] buttons. A click
//! on a pill stays on it: it never reaches the scrim, which closes the viewer.

use gpui::{AnyElement, App, Div, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Window, div, px};

use crate::theme::{ActiveTheme, StyledType, TypeSize, radius, space};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Bar,
    Tag,
    Caption,
    Said(Option<Hsla>),
}

/// One of the viewer's pills.
#[derive(IntoElement)]
pub struct ViewerPill {
    id: ElementId,
    base: Div,
    form: Form,
    children: Vec<AnyElement>,
}

impl ViewerPill {
    /// A pill holding words and buttons, found by tests as `id`.
    pub fn bar(id: impl Into<ElementId>) -> Self {
        Self { id: id.into(), base: div(), form: Form::Bar, children: Vec::new() }
    }

    /// A small tag inside a bar.
    pub fn tag(id: impl Into<ElementId>, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        Self { id: id.into(), base: div(), form: Form::Tag, children: vec![words.into_any_element()] }
    }

    /// A caption laid under the picture: one line, cut off where it's long.
    pub fn caption(id: impl Into<ElementId>, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        Self { id: id.into(), base: div(), form: Form::Caption, children: vec![words.into_any_element()] }
    }

    /// One line said over the picture, in `tone`'s colour (none: the chrome's muted words).
    pub fn said(id: impl Into<ElementId>, words: impl Into<SharedString>, tone: Option<Hsla>) -> Self {
        let words: SharedString = words.into();
        Self { id: id.into(), base: div(), form: Form::Said(tone), children: vec![words.into_any_element()] }
    }
}

impl ParentElement for ViewerPill {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements)
    }
}

impl Styled for ViewerPill {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl RenderOnce for ViewerPill {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let v = cx.theme().colors.viewer.clone();
        let selector = self.id.to_string();
        let pill = self.base.id(self.id).debug_selector(move || selector).rounded(radius::PILL);
        let pill = match self.form {
            Form::Bar => pill.min_w_0().flex().items_center().gap(space::S2).px(space::S3).h(px(34.)).bg(v.pill).border_1().border_color(v.ink.opacity(0.14)),
            Form::Tag => pill.flex_none().px(px(7.)).py(px(1.)).bg(v.ink.opacity(0.10)).text_ui(TypeSize::Caption).text_color(v.text_muted),
            Form::Caption => pill.max_w(px(640.)).px(space::S3).py(px(3.)).bg(v.caption).text_ui(TypeSize::Small).text_color(v.text_muted).text_center().truncate(),
            Form::Said(tone) => pill.px(space::S3).py(px(3.)).bg(v.pill).text_ui(TypeSize::Caption).text_color(tone.unwrap_or(v.text_muted)),
        };
        pill.on_click(|_, _, cx| cx.stop_propagation()).children(self.children)
    }
}
