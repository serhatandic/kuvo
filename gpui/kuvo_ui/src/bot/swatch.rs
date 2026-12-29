//! A bot's colours to pick from.

use gpui::prelude::FluentBuilder as _;
use gpui::{AnyElement, Div, ParentElement as _, Pixels, Styled as _, div};

use super::look::{Shape, edge, face_fill};
use crate::theme::{BotTone, radius};

/// A colour to pick, `size` across: white and black have their edge, as their faces do.
pub fn swatch(shape: Shape, color: &str, tone: &BotTone, size: Pixels) -> Div {
    div()
        .size(size)
        .flex_none()
        .rounded(radius::PILL)
        .bg(face_fill(shape, color, tone))
        .when_some(edge(color, tone, 1.), |d, edge| d.border_1().border_color(edge.paint))
}

/// The colours to pick in one row, or in even ones where that is too wide: never one left alone.
pub fn swatch_rows(swatches: Vec<AnyElement>, gap: Pixels) -> Div {
    fn halves(mut left: Vec<AnyElement>, gap: Pixels) -> Div {
        let row = div().flex().flex_wrap().min_w_0().gap(gap);
        if left.len() <= 3 {
            return row.children(left);
        }
        let right = left.split_off(left.len().div_ceil(2));
        row.child(halves(left, gap)).child(halves(right, gap))
    }
    halves(swatches, gap)
}

#[cfg(test)]
mod tests {
    use gpui::{Context, InteractiveElement as _, IntoElement, Render, TestAppContext, Window, px, size};

    use super::*;

    struct Picker(usize);

    impl Render for Picker {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let swatches = (0..self.0).map(|ix| div().debug_selector(move || format!("swatch-{ix}")).size(px(32.)).flex_none().into_any_element());
            div().w_full().flex().child(swatch_rows(swatches.collect(), px(2.)))
        }
    }

    #[gpui::test]
    fn no_colour_is_left_alone_on_a_row_at_any_width(cx: &mut TestAppContext) {
        let (picker, cx) = cx.add_window_view(|_, _| Picker(0));
        for count in 10..=13 {
            for width in (110..520).step_by(6) {
                cx.simulate_resize(size(px(width as f32), px(600.)));
                picker.update(cx, |picker, cx| {
                    picker.0 = count;
                    cx.notify();
                });
                cx.run_until_parked();
                let mut rows: Vec<(f32, usize)> = Vec::new();
                for ix in 0..count {
                    let at = cx.debug_bounds(Box::leak(format!("swatch-{ix}").into_boxed_str())).unwrap();
                    assert!(at.right() <= px(width as f32), "{count} at {width}: {ix} is cut off");
                    match rows.last_mut() {
                        Some((top, many)) if *top == f32::from(at.top()) => *many += 1,
                        _ => rows.push((at.top().into(), 1)),
                    }
                }
                assert!(rows.iter().all(|(_, many)| *many > 1), "{count} at {width}: {rows:?}");
                if width as usize >= count * 34 {
                    assert_eq!(rows.len(), 1, "{count} at {width}");
                }
            }
        }
    }
}
