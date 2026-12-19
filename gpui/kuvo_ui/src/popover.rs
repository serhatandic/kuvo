//! The popover: the one raised surface for everything that floats over the window from a trigger
//! (a menu, a picker, a hover card, a ring's card, a small form opened from a row).
//!
//! It's a look, not a placement: [`crate::anchor::Popover`] puts it beside its trigger,
//! [`crate::menu::PopoverMenu`] opens one from a button. Anything drawn over the window asks for
//! it here, so every popover has the same fill, edge, shadow and corners:
//!
//! - [`Raised::popover_surface`] on any element: the surface alone, its layout left to the caller;
//! - [`PopoverCard`]: the surface with a card's room inside (a hover card, a person, a session).
//!
//! Dialogs over the whole window use [`crate::dialog::Modal`] instead, with larger corners.
//!
//! (One surface for every popover, menu and card alike, rather than a menu's and a card's: the
//! window has one height above the page, so whatever floats there looks the same.)

use gpui::{AnyElement, App, IntoElement, ParentElement, Pixels, RenderOnce, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::theme::{ActiveTheme, radius, space};

/// Horizontal padding inside a menu entry or a popover row, beyond the surface's own inset.
pub const ROW_SIDE: Pixels = space::S2;

/// The room inside a popover's edge: none (a list that draws its own rows to the edge), a menu's,
/// a small form's or a card's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Inset {
    /// Nothing: what's inside reaches the edge (it clips its own corners).
    #[default]
    None,
    /// A menu's: rows with their own 8 px corners nest in the 12 px ones.
    Menu,
    /// A small form or a toolbar of buttons opened from a row (a rename, a quote's reply).
    Form,
    /// A card's: a person, a session, a ring.
    Card,
}

impl Inset {
    pub fn pixels(self) -> Pixels {
        match self {
            Inset::None => px(0.),
            Inset::Menu => space::S1,
            Inset::Form => space::S3,
            Inset::Card => space::S4,
        }
    }
}

/// The popover's surface on any element.
pub trait Raised: Styled + Sized {
    /// Raised fill, a hairline edge, the raised shadow and the popover's corners. Lay out what's
    /// inside as it needs; put `.occlude()` on whatever holds it so what's under it isn't reached.
    fn popover_surface(self, cx: &App) -> Self {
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

    /// [`Raised::popover_surface`] with room inside its edge.
    fn popover_inset(self, inset: Inset, cx: &App) -> Self {
        self.popover_surface(cx).p(inset.pixels())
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
    inset: Inset,
    children: Vec<AnyElement>,
}

impl Default for PopoverCard {
    fn default() -> Self {
        Self::new()
    }
}

impl PopoverCard {
    pub fn new() -> Self {
        Self { width: Some(CARD_WIDTH), inset: Inset::Card, children: Vec::new() }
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

    pub fn inset(mut self, inset: Inset) -> Self {
        self.inset = inset;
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
        div().when_some(self.width, |d, w| d.w(w)).max_w_full().popover_inset(self.inset, cx).children(self.children)
    }
}

/// A [`PopoverCard`]'s frame as a `div`, for a caller that builds on it (a card that's one of
/// several a match draws). Like it, held by something that occludes.
pub fn card(cx: &App) -> gpui::Div {
    div().w(CARD_WIDTH).max_w_full().popover_inset(Inset::Card, cx)
}
