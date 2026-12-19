//! The popover: the one raised surface for everything that floats over the window from a trigger
//! (a menu, a picker, a hover card, a ring's card, a small form opened from a row).
//!
//! It's a look, not a placement: [`crate::anchor::Popover`] puts it beside its trigger,
//! [`crate::menu::PopoverMenu`] opens one from a button. Anything drawn over the window asks for
//! it here, so every popover has the same fill, edge, shadow and corners:
//!
//! - [`Raised::popover_surface`] for rows, including menus. Give headings [`ROW_SIDE`] too.
//! - [`Raised::popover_content`] or [`PopoverCard`] for plain content and forms.
//! - [`Raised::popover_shell`] for pickers with edge-to-edge headers and scrolling lists.
//!
//! Dialogs over the whole window use [`crate::dialog::Modal`] instead, with larger corners.
//!
//! (One surface for every popover, menu and card alike, rather than a menu's and a card's: the
//! window has one height above the page, so whatever floats there looks the same.)

use gpui::{AnyElement, App, IntoElement, ParentElement, Pixels, RenderOnce, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::theme::{ActiveTheme, radius, space};

/// The inset of a row's fill from the popover border. The row's 8 px corners nest
/// inside the surface's 12 px corners.
pub const CARD_INSET: Pixels = space::S1;

/// From the row's edge to its first icon or text. Headings and dividers share that edge.
pub const ROW_SIDE: Pixels = space::S2;

/// The full inset for plain content and for picker headers spanning the surface.
pub fn content_side() -> Pixels {
    CARD_INSET + ROW_SIDE
}

/// Rows with a border already have a pixel on either side.
pub fn bordered_row_side() -> Pixels {
    ROW_SIDE - px(1.)
}

/// The popover's surface on any element.
pub trait Raised: Styled + Sized {
    /// A card of rows. The holder owns occlusion so it can track hover over the whole card.
    fn popover_surface(self, cx: &App) -> Self {
        self.popover_shell(cx).p(CARD_INSET)
    }

    /// Plain content starts where the first icon in a row would start.
    fn popover_content(self, cx: &App) -> Self {
        self.popover_shell(cx).p(content_side())
    }

    /// For pickers whose list owns the inset so the header can span the surface.
    fn popover_shell(self, cx: &App) -> Self {
        let theme = cx.theme();
        self.rounded(radius::POPOVER).bg(theme.colors.elevated).border_1().border_color(theme.colors.border).shadow(theme.elevated_shadow())
    }

    /// A dialog's surface: the popover's, with a card's larger corners, for what's centred over
    /// the dimmed window rather than beside a trigger. [`crate::dialog::Modal`] draws its frame
    /// with it; a sheet that lays out its own header and foot (a form that scrolls) uses it alone.
    fn dialog_surface(self, cx: &App) -> Self {
        let theme = cx.theme();
        self.rounded(radius::CARD).bg(theme.colors.elevated).border_1().border_color(theme.colors.border).shadow(theme.elevated_shadow())
    }
}

impl<T: Styled> Raised for T {}

/// The width a card takes unless told otherwise.
pub const CARD_WIDTH: Pixels = px(280.);

/// A floating card: a popover with a card's room inside and a set width (280 unless told), for a
/// hover card, a person, a session or a ring's card. Put `.occlude()` on whatever holds it, so
/// what's under it isn't reached; it doesn't occlude itself, so a holder that keeps it open while
/// the pointer is on it (`on_hover`) still sees the pointer over all of it, not only its padding.
#[derive(IntoElement)]
pub struct PopoverCard {
    width: Option<Pixels>,
    children: Vec<AnyElement>,
}

impl Default for PopoverCard {
    fn default() -> Self {
        Self::new()
    }
}

impl PopoverCard {
    pub fn new() -> Self {
        Self { width: Some(CARD_WIDTH), children: Vec::new() }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// As wide as what's inside.
    pub fn fit(mut self) -> Self {
        self.width = None;
        self
    }
}

impl ParentElement for PopoverCard {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements)
    }
}

impl RenderOnce for PopoverCard {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div().when_some(self.width, |d, w| d.w(w)).max_w_full().popover_content(cx).children(self.children)
    }
}

/// A [`PopoverCard`]'s frame as a `div`, for a caller that builds on it (a card that's one of
/// several a match draws). Like it, held by something that occludes.
pub fn card(cx: &App) -> gpui::Div {
    div().w(CARD_WIDTH).max_w_full().popover_content(cx)
}
