//! The lines of a card that sums up what's behind it.

use gpui::{Bounds, Context, IntoElement, ParentElement, Pixels, Render, Styled, TestAppContext, VisualTestContext, Window, div, px};
use kuvo_ui::{Appearance, Theme, summary::{SummaryLine, Voice}};

/// A line of a section where much waits, on a card `width` wide.
struct Host {
    width: Pixels,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(self.width).child(
            SummaryLine::new("line", "Sessions")
                .words("72 waiting", Voice::Attention)
                .words(", 22 failed", Voice::Failed)
                .words(", 338 at work", Voice::Quiet)
                .count(Some(432)),
        )
    }
}

fn at(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} isn't drawn"))
}

#[gpui::test]
fn a_lines_words_end_inside_it_however_narrow(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let (host, cx) = cx.add_window_view(|_, _| Host { width: px(600.) });
    cx.run_until_parked();
    let parts = ["line-said-0", "line-said-1", "line-said-2"];
    let whole = parts.map(|part| at(cx, part).size.width);
    for width in (120..600).rev().step_by(20) {
        host.update(cx, |host, cx| {
            host.width = px(width as f32);
            cx.notify();
        });
        cx.run_until_parked();
        let room = at(cx, "line-words");
        for part in parts {
            let part = at(cx, part);
            assert!(part.right() <= room.right() + px(0.5), "it runs out of its line at {width}: {part:?} in {room:?}");
        }
        // (What's said first needs you: it's whole for as long as it fits.)
        assert!((at(cx, parts[0]).size.width - whole[0].min(room.size.width)).abs() <= px(0.5), "cut too early at {width}");
    }
    assert!(at(cx, parts[0]).size.width < whole[0], "the narrowest cuts even that");
}
