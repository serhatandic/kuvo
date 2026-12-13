//! A card: the one frame a page's group of things sits in, with its header over it.
//!
//! A card is the card colour, the border colour round it and a popover's corners, the same frame
//! a card drawn a row at a time has ([`crate::row::card_piece`], for [`crate::ListRow::in_card`]).
//! What's in it is a column of parts, a hairline between each two (inset as a row's is). Each part
//! has a row's room round it (20 px at the sides, 16 over and under; [`Card::dense`]: 12), or none
//! ([`Card::flush`]) for parts that bring their own (rows, a list, a picture).
//!
//! A headed card ([`Card::header`]) has its [`crate::ListHeader`] over it, which says what's in
//! it: a card on a page never floats without one, unless it's the page's only thing or the
//! heading above it says what it is.

use gpui::{
    AnyElement, App, Div, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, SharedString, StyleRefinement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    group::ListHeader,
    row::card_piece,
    theme::{ActiveTheme as _, StyledType as _, TypeSize, radius, space},
};

/// How much room a card's parts have.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Room {
    #[default]
    Sparse,
    Dense,
    Flush,
}

/// A card of parts, under its header.
#[derive(IntoElement)]
pub struct Card {
    base: Div,
    selector: Option<String>,
    header: Option<ListHeader>,
    parts: Vec<AnyElement>,
    room: Room,
    featured: bool,
    fills: bool,
    band: Option<(SharedString, Option<SharedString>)>,
}

impl Default for Card {
    fn default() -> Self {
        Self::new()
    }
}

impl Card {
    pub fn new() -> Self {
        Self { base: div(), selector: None, header: None, parts: Vec::new(), room: Room::Sparse, featured: false, fills: false, band: None }
    }

    /// Found by this in tests (`debug_bounds`): the card's frame, not its header.
    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// What's in it, said over it.
    pub fn header(mut self, header: ListHeader) -> Self {
        self.header = Some(header);
        self
    }

    /// Its parts have a dense list's room: 12 px over and under.
    pub fn dense(mut self) -> Self {
        self.room = Room::Dense;
        self
    }

    /// The one to look at first among cards side by side (a plan that's recommended): an accent
    /// edge and a soft glow of it under the card's own shadow.
    pub fn featured(mut self, featured: bool) -> Self {
        self.featured = featured;
        self
    }

    /// A slim band across its top, a hairline under it: what holds for this card alone, said
    /// before it (a plan's "Launch price"), and optionally at its end what marks it out
    /// ("Recommended"). Tinted with the accent, solid on a [`Card::featured`] one. Cards side by
    /// side all have one or none, so what's under them starts level. Never for a problem (that's
    /// a [`crate::Notice`]).
    pub fn band(mut self, start: impl Into<SharedString>, end: Option<SharedString>) -> Self {
        self.band = Some((start.into(), end));
        self
    }

    /// As tall as the room it's given (in a column that's a grid's row, beside a taller card):
    /// cards side by side end on one line, the room left under its last part.
    pub fn fills(mut self) -> Self {
        self.fills = true;
        self
    }

    /// Its parts bring their own room (rows, a list, a picture): none round them, and the
    /// hairline between them goes from side to side.
    pub fn flush(mut self) -> Self {
        self.room = Room::Flush;
        self
    }
}

impl ParentElement for Card {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.parts.extend(elements)
    }
}

impl Styled for Card {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

/// The room at a card's sides, which its hairlines are inset by.
pub const CARD_SIDE: Pixels = space::S5;

impl RenderOnce for Card {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let border = cx.theme().colors.border;
        let accent = cx.theme().colors.accent;
        let mut glow = cx.theme().card_shadow();
        glow.push(gpui::BoxShadow { color: accent.opacity(0.18), offset: gpui::point(gpui::px(0.), gpui::px(10.)), blur_radius: gpui::px(28.), spread_radius: gpui::px(-6.), inset: false });
        let room = self.room;
        let featured = self.featured;
        // (Inside the frame's edge and rounded with it: a frame clips square.)
        let band = self.band.map(|(start, end)| {
            let (fill, words, line) = if featured { (accent, cx.theme().colors.text_on_accent, accent) } else { (accent.opacity(0.07), cx.theme().colors.accent_text, border) };
            div()
                .w_full()
                .px(CARD_SIDE)
                .py(space::S1_5)
                .rounded_t(radius::POPOVER - px(1.))
                .bg(fill)
                .border_b_1()
                .border_color(line)
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S3)
                .text_ui(TypeSize::Small)
                .semibold()
                .text_color(words)
                .child(div().min_w_0().truncate().child(start))
                .children(end.map(|end| div().flex_none().child(end)))
        });
        let parts = self.parts.into_iter().enumerate().map(|(ix, part)| {
            let first = ix == 0;
            match room {
                Room::Flush => div().w_full().min_w_0().when(!first, |d| d.border_t_1().border_color(border)).child(part),
                Room::Sparse | Room::Dense => div().w_full().min_w_0().px(CARD_SIDE).child(
                    div()
                        .w_full()
                        .min_w_0()
                        .py(if room == Room::Dense { space::S3 } else { space::S4 })
                        .when(!first, |d| d.border_t_1().border_color(border))
                        .child(part),
                ),
            }
        });
        let frame = card_piece(true, true, cx)
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when(featured, |d| d.border_color(accent).shadow(glow))
            .when(self.fills, |d| d.flex_grow(1.))
            .when_some(self.selector, |d, selector| d.debug_selector(move || selector))
            .children(band)
            .children(parts);
        // (What the caller styles, its width and margins, is the card with its header.)
        self.base.min_w_0().flex().flex_col().when(self.fills, |d| d.flex_grow(1.)).children(self.header).child(frame)
    }
}
