//! The one line between two things: groups in a sidebar, a bar and what's under it, the parts of
//! a card, items side by side in a bar.
//!
//! A divider is a 1 px line in the theme's border colour, across its parent (or, upright, 16 px
//! tall, or as tall as its row with [`Divider::full`]; a horizontal one takes the width it's
//! given, less its margins). [`Divider::inset`] keeps it off its parent's edges, as a sidebar's
//! rows are;
//! [`Divider::strong`] draws it in the stronger border colour, as a menu's separators are, for a
//! line on a raised surface. Room around it is the caller's (`.my(space::S2)`): a divider is only
//! the line, never a box with a border on one side.

use gpui::{App, Div, InteractiveElement as _, IntoElement, Pixels, RenderOnce, StyleRefinement, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::theme::{ActiveTheme, space};

/// A 1 px line between two things.
#[derive(IntoElement)]
pub struct Divider {
    base: Div,
    upright: bool,
    full: bool,
    inset: bool,
    strong: bool,
    accented: bool,
    selector: Option<String>,
}

impl Divider {
    /// Across its parent, between two things one over the other.
    pub fn horizontal() -> Self {
        Self { base: div(), upright: false, full: false, inset: false, strong: false, accented: false, selector: None }
    }

    /// Between rows on a raised surface. The surface already supplies its outer padding.
    pub fn popover() -> Self {
        Self::horizontal().strong().mx(crate::popover::ROW_SIDE)
    }

    /// Inside a row with its own height or padding. Anchor with top_0 or bottom_0
    /// so the line takes no room from the row's contents.
    pub fn row_edge(side: Pixels) -> Self {
        Self::horizontal().absolute().left(side).right(side)
    }

    /// Upright, 16 px tall, between two things side by side (in a bar).
    pub fn vertical() -> Self {
        Self { upright: true, ..Self::horizontal() }
    }

    /// Upright, as tall as what it stands between (figures side by side), rather than a bar's
    /// 16 px.
    pub fn full(mut self) -> Self {
        self.full = true;
        self
    }

    /// Kept off its parent's edges (8 px each side, or 6 px over and under upright), as a
    /// sidebar's rows are.
    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }

    /// In the stronger border colour: a line on a raised surface (a menu, a popover).
    pub fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// Highlight the column whose search is active.
    pub fn accented(mut self, accented: bool) -> Self {
        self.accented = accented;
        self
    }

    /// Found by this in tests (`debug_bounds`).
    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }
}

impl Styled for Divider {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl RenderOnce for Divider {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let color = if self.accented { c.accent } else if self.strong { c.border_strong } else { c.border };
        let line = if self.upright {
            self.base.flex_none().w(px(1.)).when(!self.full, |d| d.h(px(16.))).when(self.inset, |d| d.my(space::S1_5))
        } else {
            self.base.flex_none().h(px(1.)).min_w_0().when(self.inset, |d| d.mx(space::S2))
        };
        line.bg(color).when_some(self.selector, |d, selector| d.debug_selector(move || selector))
    }
}
