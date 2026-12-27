//! A code's field drawn as the places its letters go in ([`TextField::in_places`]): what's typed,
//! pasted or taken away is the field's as ever, only seen a letter to a place.

use gpui::{Hsla, IntoElement, ParentElement, Pixels, Styled, div, prelude::FluentBuilder as _, px};

use super::TextField;
use crate::theme::{Colors, MONO_FONT, scaled};

const WIDE: f32 = 46.;
const HIGH: f32 = 58.;
const BETWEEN: f32 = 8.;
const BETWEEN_GROUPS: f32 = 22.;

/// How wide `groups` groups of `size` places are.
pub fn width(groups: usize, size: usize) -> Pixels {
    let (groups, size) = (groups as f32, size as f32);
    px(groups * (size * (WIDE + BETWEEN) - BETWEEN) + (groups - 1.) * BETWEEN_GROUPS)
}

/// Where the place `ix` begins.
fn starts(ix: usize, size: usize) -> f32 {
    ix as f32 * (WIDE + BETWEEN) + (ix / size) as f32 * (BETWEEN_GROUPS - BETWEEN)
}

/// The middle of the place `ix`, from where the first begins.
pub fn middle(ix: usize, size: usize) -> Pixels {
    px(starts(ix, size) + WIDE / 2.)
}

impl TextField {
    /// Each letter of a code ([`Self::grouped`]) in a place of its own, `groups` groups of them.
    pub fn in_places(mut self, groups: usize) -> Self {
        self.places = Some(groups);
        self
    }

    fn size_of_groups(&self) -> usize {
        self.grouped.unwrap_or(4)
    }

    /// Which letter is at `offset` in its text, whose dashes have no place.
    fn letter_at(&self, offset: usize) -> usize {
        self.content[..offset].chars().filter(|letter| *letter != '-').count()
    }

    /// Where in its text a pointer `x` into the places is.
    pub(super) fn offset_in_places(&self, x: Pixels) -> usize {
        let size = self.size_of_groups();
        let letters = self.letter_at(self.content.len());
        let letter = (0..letters).find(|ix| f32::from(x) < starts(*ix, size) + WIDE / 2.).unwrap_or(letters);
        (letter + letter / size).min(self.content.len())
    }

    pub(super) fn drawn_in_places(&self, groups: usize, focused: bool, c: &Colors) -> impl IntoElement {
        let size = self.size_of_groups();
        let letters: Vec<char> = self.content.chars().filter(|letter| *letter != '-').collect();
        let selected = self.letter_at(self.selection.start)..self.letter_at(self.selection.end);
        let cursor = (focused && !self.disabled && selected.is_empty()).then(|| self.letter_at(self.cursor()));
        // (After the last letter there's no place left: it's still at that one.)
        let last = groups * size - 1;
        let at = cursor.map(|cursor| cursor.min(last));
        let ink = if self.disabled { c.text_muted } else { c.text };
        let caret = |color: Hsla| div().w(px(2.)).h(px(26.)).flex_none().bg(color);
        let place = |ix: usize| {
            let letter = letters.get(ix);
            let here = at == Some(ix);
            div()
                .w(px(WIDE))
                .h(px(HIGH))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(11.))
                .bg(if selected.contains(&ix) { c.selection } else { c.element })
                .border_2()
                .border_color(if self.error.is_some() { c.danger } else if here { c.accent } else { c.element.opacity(0.) })
                .when(here && self.caret_visible, |d| d.child(caret(c.accent).when(letter.is_some(), |d| if cursor > Some(last) { d.absolute().right(px(5.)) } else { d.absolute().left(px(5.)) })))
                .children(letter.map(|letter| letter.to_string()))
        };
        div()
            .relative()
            .flex()
            .gap(px(BETWEEN_GROUPS))
            .font_family(MONO_FONT)
            .text_size(scaled(px(25.)))
            .line_height(scaled(px(32.)))
            .text_color(ink)
            .children((0..groups).map(|group| div().flex().gap(px(BETWEEN)).children((0..size).map(|ix| place(group * size + ix).relative()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};

    #[gpui::test]
    fn a_press_goes_to_the_letter_in_that_place(cx: &mut TestAppContext) {
        let field = cx.new(|cx| TextField::new(cx).grouped(4).in_places(3));
        field.update(cx, |field, cx| {
            field.set_text("k7qm4t", cx);
            assert_eq!(field.text(), "K7QM-4T");
            let press = |ix: usize, into: f32| field.offset_in_places(px(starts(ix, 4) + into));
            // Before a letter from its left half, after it from its right; past the last one, at the end.
            assert_eq!([press(0, 2.), press(0, 40.), press(3, 40.), press(4, 2.), press(5, 40.), press(9, 2.)], [0, 1, 5, 5, 7, 7]);
            assert_eq!((field.letter_at(4), field.letter_at(5), field.letter_at(7)), (4, 4, 6));
        });
        assert_eq!(width(3, 4), px(starts(11, 4) + WIDE));
    }

    #[gpui::test]
    fn what_there_is_no_place_for_isnt_taken(cx: &mut TestAppContext) {
        let field = cx.new(|cx| TextField::new(cx).grouped(4).in_places(3));
        field.update(cx, |field, cx| {
            field.set_text("k7qm-4txw-9r2c, once", cx);
            assert_eq!(field.text(), "K7QM-4TXW-9R2C");
        });
        // Written between two letters: the code around it stays whole, the caret where it was.
        assert_eq!(super::super::in_groups("K7QXM-4TXW-9R2C", 4, 4, Some(12)), ("K7QM-4TXW-9R2C".into(), 3));
    }
}
