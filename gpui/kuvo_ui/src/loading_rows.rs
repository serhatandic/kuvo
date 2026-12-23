//! [`LoadingRows`]: a list still being read, as the still shapes of its rows. They are
//! [`ListRow`]s of the list's own [`RowShape`], so the real rows take their places without
//! anything moving. A list that couldn't be read is one row of the same shape
//! ([`crate::CouldntLoad::like_rows`]).
//!
//! They don't move, and a quick read never shows them: they come after 200 ms, their room kept
//! from the start.

use gpui::{App, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px, relative};

use crate::{
    row::{ListRow, RowSpacing},
    small::LOADING_SHOWS_AFTER,
    theme::{ActiveTheme as _, TextRole, TypeSize, radius, space},
};

/// How a list's rows are laid out, given once for its rows' shapes and its failed row: give it
/// what its [`ListRow`]s are given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowShape {
    pub(crate) tile: Pixels,
    pub(crate) lines: u8,
    pub(crate) spacing: RowSpacing,
    pub(crate) inset: bool,
    pub(crate) card: bool,
    pub(crate) ruled: bool,
    pub(crate) end: Pixels,
}

impl RowShape {
    /// Rows with a tile (an icon, a picture) this size at their start, a title and a line under it.
    pub fn new(tile: Pixels) -> Self {
        Self { tile, lines: 2, spacing: RowSpacing::Sparse, inset: false, card: false, ruled: false, end: px(0.) }
    }

    /// Only a title.
    pub fn one_line(mut self) -> Self {
        self.lines = 1;
        self
    }

    /// As [`ListRow::spacing`].
    pub fn spacing(mut self, spacing: RowSpacing) -> Self {
        self.spacing = spacing;
        self
    }

    /// As [`ListRow::inset`].
    pub fn inset(mut self) -> Self {
        self.inset = true;
        self
    }

    /// In a card of their own, as [`ListRow::in_card`].
    pub fn in_card(mut self) -> Self {
        self.card = true;
        self
    }

    /// As [`ListRow::ruled`].
    pub fn ruled(mut self) -> Self {
        self.ruled = true;
        self
    }

    /// Room at the end for the rows' control (a switch's or a button's width).
    pub fn end(mut self, width: Pixels) -> Self {
        self.end = width;
        self
    }

    /// `row`, laid out as this list's row `ix` of `count`.
    pub(crate) fn lay(self, row: ListRow, ix: usize, count: usize) -> ListRow {
        let row = row.spacing(self.spacing);
        let row = if self.inset { row.inset() } else { row };
        let row = if self.ruled { row.ruled(true) } else { row };
        if self.card { row.in_card(ix == 0, ix + 1 == count) } else { row }
    }
}

/// How wide each row's title and line are, of the room they have: uneven, as words are.
const WIDTHS: [(f32, f32); 4] = [(0.34, 0.72), (0.46, 0.58), (0.28, 0.66), (0.4, 0.48)];

/// A list still being read.
#[derive(IntoElement)]
pub struct LoadingRows {
    id: SharedString,
    words: SharedString,
    shape: RowShape,
    count: usize,
}

impl LoadingRows {
    /// Found by tests as `id`, its rows as `{id}-{n}`; `words` are for a screen reader ("Loading
    /// skills").
    pub fn new(id: impl Into<SharedString>, words: impl Into<SharedString>, shape: RowShape) -> Self {
        Self { id: id.into(), words: words.into(), shape, count: 8 }
    }

    /// As many as the list had last time (8 the first time).
    pub fn count(mut self, count: usize) -> Self {
        self.count = count.max(1);
        self
    }
}

/// Whether a read has taken long enough to show what's being read.
fn shown(id: &SharedString, window: &mut Window, cx: &mut App) -> bool {
    *window
        .use_keyed_state((gpui::ElementId::from(id.clone()), "shown"), cx, |_, cx| {
            cx.spawn(async move |shown, cx| {
                cx.background_executor().timer(LOADING_SHOWS_AFTER).await;
                shown
                    .update(cx, |shown, cx| {
                        *shown = true;
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
            false
        })
        .read(cx)
}

impl RenderOnce for LoadingRows {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, words, shape, count } = self;
        let shown = shown(&id, window, cx);
        let fill = cx.theme().colors.selected;
        // (A line of the row's own height, its shape a little smaller, as letters are.)
        let line = |size: TypeSize, width: f32, thick: Pixels| {
            div().h(size.line_height()).flex().items_center().child(div().w(relative(width)).h(thick).rounded(radius::SMALL).bg(fill))
        };
        let rows = (0..count).map(|ix| {
            let (title, under) = WIDTHS[ix % WIDTHS.len()];
            let row = ListRow::new(SharedString::from(format!("{id}-{ix}")), "").body(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(line(TypeSize::Body, title, px(10.)))
                    .when(shape.lines > 1, |d| d.child(line(TypeSize::Small, under, px(8.)))),
            );
            let row = if shape.tile > px(0.) { row.start_slot(div().size(shape.tile).rounded(radius::NAV).bg(fill)) } else { row };
            let row = if shape.end > px(0.) { row.end_slot(div().w(shape.end).h(px(18.)).rounded(radius::NAV).bg(fill)) } else { row };
            shape.lay(row, ix, count)
        });
        let selector = id.to_string();
        div()
            .id(gpui::ElementId::from(id.clone()))
            .debug_selector(move || selector)
            .aria_label(words)
            .w_full()
            .flex()
            .flex_col()
            .when(!shown, |d| d.invisible())
            .children(rows)
    }
}

/// A text still being read, as the still shapes of its lines, where it will be.
#[derive(IntoElement)]
pub struct LoadingText {
    id: SharedString,
    words: SharedString,
}

impl LoadingText {
    /// As [`LoadingRows::new`].
    pub fn new(id: impl Into<SharedString>, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), words: words.into() }
    }
}

impl RenderOnce for LoadingText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, words } = self;
        let shown = shown(&id, window, cx);
        let fill = cx.theme().colors.selected;
        let selector = id.to_string();
        div()
            .id(gpui::ElementId::from(id))
            .debug_selector(move || selector)
            .aria_label(words)
            .w_full()
            .flex()
            .flex_col()
            .when(!shown, |d| d.invisible())
            .children([0.94, 0.88, 0.96, 0.52].map(|width| {
                div().h(TextRole::Reading.line_height()).flex().items_center().child(div().w(relative(width)).h(px(10.)).rounded(radius::SMALL).bg(fill))
            }))
    }
}

/// A few words still being worked out (a size being measured), as their still shape: the words take
/// its place and what's beside them stays.
#[derive(IntoElement)]
pub struct LoadingWords {
    id: SharedString,
    words: SharedString,
}

impl LoadingWords {
    /// `words` are for a screen reader ("Measuring").
    pub fn new(id: impl Into<SharedString>, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), words: words.into() }
    }
}

impl RenderOnce for LoadingWords {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let selector = self.id.to_string();
        div()
            .id(gpui::ElementId::from(self.id))
            .debug_selector(move || selector)
            .aria_label(self.words)
            .flex_none()
            .w(px(52.))
            .h(px(12.))
            .rounded(radius::SMALL)
            .bg(cx.theme().colors.selected)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Context, Render, TestAppContext, VisualTestContext, size};

    use super::*;
    use crate::{CouldntLoad, theme::{Appearance, Theme}};

    const SHAPE: fn() -> RowShape = || RowShape::new(px(32.)).spacing(RowSpacing::Dense).end(px(30.));

    /// A list as it's read: its shapes, its rows, and that it couldn't be.
    #[derive(Clone, Copy, PartialEq)]
    enum List {
        Loading,
        Read,
        Failed { again: bool },
    }

    impl Render for List {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w_full().flex().flex_col().map(|d| match *self {
                List::Loading => d.child(LoadingRows::new("list", "Loading skills", SHAPE()).count(3)),
                List::Read => d.children((0..3).map(|ix| {
                    ListRow::new(SharedString::from(format!("list-{ix}")), "Release notes")
                        .description("Writes them from what changed.")
                        .spacing(RowSpacing::Dense)
                        .start_slot(div().debug_selector(move || format!("tile-{ix}")).size(px(32.)))
                        .end_slot(div().debug_selector(move || format!("end-{ix}")).w(px(30.)).h(px(18.)))
                })),
                List::Failed { again } => d.child(CouldntLoad::new("list-failed", "Couldn’t load your skills.").then("studio-mini didn’t answer.").on_retry(|_, _, _| {}).retrying(again).like_rows(SHAPE())),
            })
        }
    }

    fn open(cx: &mut TestAppContext, list: List) -> (gpui::Entity<List>, &mut VisualTestContext) {
        cx.update(|cx| Theme::init(Appearance::Light, cx));
        let (list, cx) = cx.add_window_view(|_, _| list);
        cx.simulate_resize(size(px(700.), px(500.)));
        cx.run_until_parked();
        (list, cx)
    }

    fn turn<'a>(list: &gpui::Entity<List>, to: List, cx: &mut VisualTestContext) {
        list.update(cx, |list, cx| {
            *list = to;
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_real_rows_take_the_shapes_places(cx: &mut TestAppContext) {
        let (list, cx) = open(cx, List::Loading);
        cx.executor().advance_clock(LOADING_SHOWS_AFTER);
        cx.run_until_parked();
        let shapes: Vec<_> = (0..3).map(|ix| cx.debug_bounds(["list-0", "list-1", "list-2"][ix]).expect("a shape")).collect();
        turn(&list, List::Read, cx);
        let rows: Vec<_> = (0..3).map(|ix| cx.debug_bounds(["list-0", "list-1", "list-2"][ix]).expect("a row")).collect();
        assert_eq!(shapes, rows);
    }

    #[gpui::test]
    fn a_failed_list_is_one_row_like_its_rows_and_stays_while_it_tries_again(cx: &mut TestAppContext) {
        let (list, cx) = open(cx, List::Read);
        let (row, tile, end) = (cx.debug_bounds("list-0").unwrap(), cx.debug_bounds("tile-0").unwrap(), cx.debug_bounds("end-0").unwrap());
        turn(&list, List::Failed { again: false }, cx);
        let failed = cx.debug_bounds("list-failed").expect("the failed row");
        assert_eq!(failed, row);
        assert_eq!(cx.debug_bounds("list-failed-mark").expect("its mark"), tile);
        let button = cx.debug_bounds("list-failed-retry").expect("Try Again");
        assert_eq!(button.right(), end.right(), "at the end, where the rows have their control");
        turn(&list, List::Failed { again: true }, cx);
        assert_eq!(cx.debug_bounds("list-failed"), Some(failed));
        assert_eq!(cx.debug_bounds("list-failed-retry"), Some(button), "it turns in its place");
    }
}
