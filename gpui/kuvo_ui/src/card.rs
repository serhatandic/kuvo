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
    AnyElement, App, Div, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, StyleRefinement, Styled, Window, div,
    prelude::FluentBuilder as _,
};

use crate::{
    group::ListHeader,
    row::card_piece,
    theme::{ActiveTheme as _, space},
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
}

impl Default for Card {
    fn default() -> Self {
        Self::new()
    }
}

impl Card {
    pub fn new() -> Self {
        Self { base: div(), selector: None, header: None, parts: Vec::new(), room: Room::Sparse }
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
        let room = self.room;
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
            .when_some(self.selector, |d, selector| d.debug_selector(move || selector))
            .children(parts);
        // (What the caller styles, its width and margins, is the card with its header.)
        self.base.min_w_0().flex().flex_col().children(self.header).child(frame)
    }
}
