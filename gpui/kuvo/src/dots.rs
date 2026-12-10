//! The quiet dots: a small blue one for something new you haven't opened (a reply, finished
//! work), a warm amber one for something that waits on you (a question, a permission). Never a
//! count. What each one means is the box's to say; this only draws them.

use gpui::{AnyElement, App, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString, Styled, div, px};
use kuvo_ui::{ActiveTheme, DotSize, StatusDot, theme::{APCA_MARK, ensure_minimum_contrast}};

/// A dot in a row: beside a session, a bot, a group chat or a project.
const ROW: DotSize = DotSize::Small;
/// The ring cut around a rail icon's dot in what's behind it.
const CUT: Pixels = px(2.);
/// How far the dot sits past the icon's top-right corner, so it rests on the glyph's shoulder.
const OVER: Pixels = px(-2.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    /// Something new you haven't opened.
    New,
    /// Something that waits on you.
    NeedsYou,
}

impl Dot {
    /// Its colour, the theme's: the accent's blue for new, amber for what waits on you.
    pub fn color(self, cx: &App) -> Hsla {
        let c = &cx.theme().colors;
        match self {
            Dot::New => c.accent,
            Dot::NeedsYou => c.warning,
        }
    }

    /// What it means, in a few words: what it says on hover.
    pub fn words(self) -> &'static str {
        match self {
            Dot::New => "Something new",
            Dot::NeedsYou => "Waiting on you",
        }
    }

    /// A row's dot.
    pub fn row(self, cx: &App) -> AnyElement {
        StatusDot::new(self.color(cx)).size(ROW).into_any_element()
    }

    /// A row's dot over a varying background (selected or hovered), nudged to the mark floor.
    pub(crate) fn row_on(self, behind: Hsla, cx: &App) -> AnyElement {
        let color = ensure_minimum_contrast(self.color(cx), behind, APCA_MARK);
        StatusDot::new(color).size(ROW).into_any_element()
    }

    /// The dot on a rail icon, at the icon's own top-right corner whether the icon is selected or
    /// not. `behind` is what shows around the icon (its tile, or the rail), and `hovered` that
    /// colour while the pointer is over the element `group` names, so the cut stays clean. It's
    /// found as `{name}-dot-new` or `{name}-dot-needs-you`.
    pub(crate) fn on_icon(self, name: &str, behind: Hsla, hovered: Hsla, group: SharedString, cx: &App) -> AnyElement {
        let color = self.color(cx);
        let selector = format!("{name}-dot-{}", if self == Dot::NeedsYou { "needs-you" } else { "new" });
        div()
            .debug_selector(move || selector)
            .absolute()
            .top(OVER)
            .right(OVER)
            .child(StatusDot::new(color).cut(behind, CUT).cut_hover(group, hovered))
            .into_any_element()
    }
}
