//! The quiet dots, each with one meaning on every screen: green for something at work, a warm amber
//! for something that waits on you (a question, a permission), blue for something new you haven't
//! opened (a reply, finished work). Never a count, and none of them moves. What each one means is
//! the box's to say; this only draws them, and is the one place that picks their colour and words.

use gpui::{AnyElement, App, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, div, px};
use kuvo_box::display_words::{AT_WORK, WAITING_ON_YOU};
use kuvo_ui::{ActiveTheme, DotSize, StatusDot, menu::Tooltip, theme::{APCA_MARK, ensure_minimum_contrast}};

/// A dot in a row: beside a session, a bot, a group chat or a project.
const ROW: DotSize = DotSize::Small;
/// The square a row's mark sits in, the size of its icons, so marks and icons line up.
pub(crate) const SLOT: Pixels = px(16.);
/// The ring cut around a rail icon's dot in what's behind it.
const CUT: Pixels = px(2.);
/// How far the dot sits past the icon's top-right corner, so it rests on the glyph's shoulder.
const OVER: Pixels = px(-2.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    /// Something at work.
    AtWork,
    /// Something new you haven't opened.
    New,
    /// Something that waits on you.
    NeedsYou,
}

impl Dot {
    /// Its colour, the theme's: green for at work, the accent's blue for new, amber for what
    /// waits on you.
    pub fn color(self, cx: &App) -> Hsla {
        let c = &cx.theme().colors;
        match self {
            Dot::AtWork => c.success,
            Dot::New => c.accent,
            Dot::NeedsYou => c.warning,
        }
    }

    /// What it means, in a few words: what it says on hover.
    pub fn words(self) -> &'static str {
        match self {
            Dot::AtWork => AT_WORK,
            Dot::New => "Something new",
            Dot::NeedsYou => WAITING_ON_YOU,
        }
    }

    fn drawn(self, color: Hsla) -> StatusDot {
        match self {
            // (A soft wash around it: it's going on now.)
            Dot::AtWork => StatusDot::new(color).halo(),
            Dot::New | Dot::NeedsYou => StatusDot::new(color).size(ROW),
        }
    }

    /// A row's dot.
    pub fn row(self, cx: &App) -> AnyElement {
        self.drawn(self.color(cx)).into_any_element()
    }

    /// The dot where there's little room: under a face in the narrow sidebar, on a button's corner.
    pub(crate) fn small(self, cx: &App) -> AnyElement {
        match self {
            Dot::AtWork => self.drawn(self.color(cx)).size(DotSize::XSmall).into_any_element(),
            Dot::New | Dot::NeedsYou => self.row(cx),
        }
    }

    /// The dot in an icon's place ([`SLOT`]), saying what it means on hover: `words`, or its own.
    /// Tests find it by `selector`.
    pub(crate) fn mark(self, selector: impl Into<SharedString>, words: Option<SharedString>, cx: &App) -> AnyElement {
        let selector: SharedString = selector.into();
        let words = words.unwrap_or_else(|| self.words().into());
        div()
            .id(selector.clone())
            .debug_selector(move || selector.to_string())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(SLOT)
            .tooltip(move |_, cx| Tooltip::new(words.clone()).build(cx))
            .child(self.row(cx))
            .into_any_element()
    }

    /// A row's dot over a varying background (selected or hovered), nudged to the mark floor.
    pub(crate) fn row_on(self, behind: Hsla, cx: &App) -> AnyElement {
        let color = ensure_minimum_contrast(self.color(cx), behind, APCA_MARK);
        self.drawn(color).into_any_element()
    }

    /// The dot on a rail icon, at the icon's own top-right corner whether the icon is selected or
    /// not. `behind` is what shows around the icon (its tile, or the rail), and `hovered` that
    /// colour while the pointer is over the element `group` names, so the cut stays clean. It's
    /// found as `{name}-dot-new` or `{name}-dot-needs-you`.
    pub(crate) fn on_icon(self, name: &str, behind: Hsla, hovered: Hsla, group: SharedString, cx: &App) -> AnyElement {
        let color = self.color(cx);
        let selector = format!("{name}-dot-{}", match self {
            Dot::AtWork => "at-work",
            Dot::NeedsYou => "needs-you",
            Dot::New => "new",
        });
        div()
            .debug_selector(move || selector)
            .absolute()
            .top(OVER)
            .right(OVER)
            .child(StatusDot::new(color).cut(behind, CUT).cut_hover(group, hovered))
            .into_any_element()
    }
}
