//! A region's data states, beside its data: still on its way, couldn't be read, or nothing there.
//! One piece each, so every view says them the same way and never draws a blank or a "0" for what
//! isn't known yet:
//!
//! - loading: [`crate::small::LoadingLabel`], or a list's own shapes, [`crate::LoadingRows`];
//! - couldn't load, with Try Again: [`CouldntLoad`] (here);
//! - nothing there: [`crate::group::Empty`].
//!
//! [`CouldntLoad`] takes [`Empty`]'s forms (a row, a card's row, a dashed box, filling a view,
//! quietly, a page's line, a picture's tile, or over a picture in the viewer) so a list that failed sits where its rows or its empty state would, and adds two of
//! its own for data that's shown but couldn't be refreshed: [`CouldntLoad::bar`] under a page's title and
//! [`CouldntLoad::note`] on one part of a page. Its Try Again is one cluster ([`retry`]): a ghost
//! button where it sits beside words, a plain one where it stands alone under them; while it runs,
//! a small spinner and its words in the button's place; after it failed again, a quiet "tried just
//! now" before it.
//!
//! (Kuvo's Try Again keeps its words and puts a spinner beside them while it runs, rather than
//! cycling dots: a press shows it was taken at once, and the words come from the box.)

use gpui::{AnyElement, App, ClickEvent, ElementId, InteractiveElement as _, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::{
    button::{Button, ButtonSize},
    group::Empty,
    icon::{Icon, IconName, IconSize},
    loading_rows::RowShape,
    row::ListRow,
    small::spinner,
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

type OnRetry = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Where it's drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Form {
    /// A row of a list, or the whole list's place (not in a card).
    Row,
    /// A card of its own, or its last row.
    Card { first: bool, last: bool },
    /// A list with nothing read at all: a dashed box.
    Boxed,
    /// Filling a view, centred; `fill`: taking the rest of its column's height.
    Whole { fill: bool },
    /// Filling its room quietly, smaller.
    Quiet,
    /// One quiet line in a dense list.
    Dense,
    /// Under a page's title, over what's shown from before: a quiet surface.
    Bar,
    /// On one part of a page with several (one computer's row): no surface, so the parts that
    /// answered don't look stale beside it.
    Note,
    /// A line of words on a page, as [`Empty::line`].
    Line,
    /// In a picture's or a file's place, as [`Empty::tile`].
    Tile,
    /// Over a picture opened in the viewer, as [`Empty::viewer`].
    Viewer,
    /// One line in a row of a list whose rows are all one height, as [`Empty::in_row`].
    InRow,
    /// In a list's place, as one of its rows.
    Like(RowShape),
}

/// What couldn't be read, why, and Try Again.
#[derive(IntoElement)]
pub struct CouldntLoad {
    id: ElementId,
    selector: Option<String>,
    icon: Option<IconName>,
    words: SharedString,
    then: Option<SharedString>,
    form: Form,
    retry: Option<Retry>,
    actions: Vec<AnyElement>,
}

struct Retry {
    label: SharedString,
    on_click: OnRetry,
    busy: bool,
    busy_words: SharedString,
    tried: Option<SharedString>,
}

impl CouldntLoad {
    /// What couldn't be read ("Couldn’t load the Library.").
    pub fn new(id: impl Into<ElementId>, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), selector: None, icon: None, words: words.into(), then: None, form: Form::Row, retry: None, actions: Vec::new() }
    }

    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// Its mark: in a circle filling a view, before its words in a row. A bar and a note always
    /// have a clock.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Why, or what to do first, under it.
    pub fn then(mut self, then: impl Into<SharedString>) -> Self {
        let then: SharedString = then.into();
        if !then.is_empty() {
            self.then = Some(then);
        }
        self
    }

    /// Try Again: reads it again. Without it, there's nothing to press (it tries by itself, or
    /// the words say what to do).
    pub fn on_retry(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.retry = Some(Retry { label: "Try Again".into(), on_click: Box::new(handler), busy: false, busy_words: "Trying again…".into(), tried: None });
        self
    }

    /// Something else that can be done (Open in Finder), after Try Again.
    pub fn action(mut self, element: impl IntoElement) -> Self {
        self.actions.push(element.into_any_element());
        self
    }

    /// Try Again's words, where the box gives its own. Call after [`Self::on_retry`].
    pub fn retry_label(mut self, label: impl Into<SharedString>) -> Self {
        if let Some(retry) = &mut self.retry {
            retry.label = label.into();
        }
        self
    }

    /// Try Again is under way: its spinner and words in the button's place, nothing to press.
    pub fn retrying(mut self, busy: bool) -> Self {
        if let Some(retry) = &mut self.retry {
            retry.busy = busy;
        }
        self
    }

    /// The words while Try Again runs ("Trying again…" unless the box says otherwise).
    pub fn retrying_words(mut self, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        if let Some(retry) = self.retry.as_mut().filter(|_| !words.is_empty()) {
            retry.busy_words = words;
        }
        self
    }

    /// Try Again failed again just now: said quietly before it ("Tried just now").
    pub fn tried(mut self, words: Option<impl Into<SharedString>>) -> Self {
        if let Some(retry) = &mut self.retry {
            retry.tried = words.map(Into::into).filter(|w: &SharedString| !w.is_empty());
        }
        self
    }

    /// A card of its own, or its last row: whether it's the card's first and last.
    pub fn in_card(mut self, first: bool, last: bool) -> Self {
        self.form = Form::Card { first, last };
        self
    }

    /// A list with nothing read at all: a dashed box of its own.
    pub fn boxed(mut self) -> Self {
        self.form = Form::Boxed;
        self
    }

    /// Filling a whole view, centred.
    pub fn whole(mut self) -> Self {
        self.form = Form::Whole { fill: false };
        self
    }

    /// Filling a whole view, taking the rest of its column's height.
    pub fn fill(mut self) -> Self {
        self.form = Form::Whole { fill: true };
        self
    }

    /// Filling its room quietly, smaller, as [`Empty::quiet`].
    pub fn quiet(mut self) -> Self {
        self.form = Form::Quiet;
        self
    }

    /// One quiet line in a dense list, as [`Empty::dense`].
    pub fn dense(mut self) -> Self {
        self.form = Form::Dense;
        self
    }

    /// Under a page's title, over what's shown from before.
    pub fn bar(mut self) -> Self {
        self.form = Form::Bar;
        self
    }

    /// On one part of a page with several.
    pub fn note(mut self) -> Self {
        self.form = Form::Note;
        self
    }

    /// A line of words on a page, under what it's about, as [`Empty::line`].
    pub fn line(mut self) -> Self {
        self.form = Form::Line;
        self
    }

    /// In a picture's or a file's place, filling the room kept for it, as [`Empty::tile`].
    pub fn tile(mut self) -> Self {
        self.form = Form::Tile;
        self
    }

    /// In a list's place, as one row of its shape: its mark where the rows have their tile, its
    /// words as their title and line, and Try Again at the end, turning in its place. The row
    /// stays until there's an answer.
    pub fn like_rows(mut self, shape: RowShape) -> Self {
        self.form = Form::Like(shape);
        self
    }

    /// One line in a row of a list whose rows are all one height, as [`Empty::in_row`].
    pub fn in_row(mut self) -> Self {
        self.form = Form::InRow;
        self
    }

    /// Over a picture opened in the viewer, as [`Empty::viewer`].
    pub fn viewer(mut self) -> Self {
        self.form = Form::Viewer;
        self
    }
}

/// Try Again's cluster, found as `{id}-retry`, `{id}-refreshing` and `{id}-tried`. `stacked`:
/// it stands alone under the words (filling a view or in a box), so it's a plain button with
/// "tried" over it; else it's beside them, a ghost one with "tried" before it.
fn retry(id: &str, retry: Retry, stacked: bool, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let Retry { label, on_click, busy, busy_words, tried } = retry;
    if busy {
        return div()
            .debug_selector({ let id = format!("{id}-refreshing"); move || id })
            .flex_none()
            .flex()
            .items_center()
            .gap(space::S1)
            // (The button's own height, so nothing moves as it turns.)
            .h(px(if stacked { 28. } else { 24. }))
            .when(!stacked, |d| d.px(space::S2))
            .child(spinner(SharedString::from(format!("{id}-spinner")), IconSize::XSmall, c.text_muted))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(busy_words))
            .into_any_element();
    }
    let tried = tried.map(|tried| div().debug_selector({ let id = format!("{id}-tried"); move || id }).text_ui(TypeSize::Small).text_color(c.text_faint).child(tried));
    let button = Button::new(SharedString::from(format!("{id}-retry")), label).size(ButtonSize::Small).on_click(on_click);
    if stacked {
        return div().flex().flex_col().items_center().gap(space::S3).children(tried).child(button).into_any_element();
    }
    div().flex_none().flex().items_center().gap(space::S2).children(tried).child(button.ghost()).into_any_element()
}

impl RenderOnce for CouldntLoad {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.selector.unwrap_or_else(|| format!("{}", self.id));
        if matches!(self.form, Form::Bar | Form::Note) {
            let bar = self.form == Form::Bar;
            let words_selector = format!("{selector}-words");
            let retry = self.retry.map(|r| retry(&selector, r, false, cx));
            return div()
                .id(self.id)
                .debug_selector({ let selector = selector.clone(); move || selector })
                .w_full()
                .flex()
                .items_center()
                .gap(space::S2)
                .when(bar, |d| {
                    d.min_h(px(36.))
                        .pl(space::S3)
                        .pr(space::S1)
                        .py(space::S1)
                        .rounded(radius::NAV)
                        // (A quiet wash of the text's own color: a surface on every theme, never an
                        // alarm.)
                        .bg(c.text.opacity(0.05))
                })
                .child(Icon::new(self.icon.unwrap_or(IconName::Clock)).size(IconSize::XSmall).color(if bar { c.icon } else { c.text_faint }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(self.words))
                        .children(self.then.map(|then| div().text_ui(TypeSize::Small).text_color(c.text_faint).child(then))),
                )
                .children(retry)
                .children(self.actions)
                .into_any_element();
        }
        if let Form::Like(shape) = self.form {
            let (words, mark) = (format!("{selector}-words"), format!("{selector}-mark"));
            // (With nothing to press it goes on by itself: a wait, not a warning.)
            let (icon, tone) = if self.retry.is_some() { (IconName::Warning, c.warning) } else { (IconName::Clock, c.icon) };
            let tile = if shape.tile > px(0.) { shape.tile } else { IconSize::Card.pixels() };
            let row = ListRow::new(self.id, "")
                .selector(selector.clone())
                .start_slot(div().debug_selector(move || mark).size(tile).flex().items_center().justify_center().child(Icon::new(self.icon.unwrap_or(icon)).size(IconSize::Card).color(tone)))
                .body(
                    div()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(space::S0_5)
                        // (As tall as its rows' words, with nothing said under it too.)
                        .when(shape.lines > 1, |d| d.min_h(TypeSize::Body.line_height() + space::S0_5 + TypeSize::Small.line_height()))
                        .child(div().debug_selector(move || words).truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(self.words))
                        .children(self.then.map(|then| div().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(then))),
                );
            let row = match self.retry {
                Some(retry) => row.end_slot(Button::new(SharedString::from(format!("{selector}-retry")), retry.label).size(ButtonSize::Row).in_place().loading(retry.busy).on_click(retry.on_click)),
                None => row,
            };
            let row = self.actions.into_iter().fold(row, ListRow::end_slot);
            // (Its button stays near its words on a wide page.)
            return div().w_full().max_w(px(560.)).child(shape.lay(row, 0, 1)).into_any_element();
        }
        let stacked = matches!(self.form, Form::Whole { .. } | Form::Boxed | Form::Quiet | Form::Tile | Form::Viewer);
        let mut empty = Empty::new(self.id, self.words).selector(selector.clone());
        if let Some(icon) = self.icon {
            empty = empty.icon(icon);
        }
        if let Some(then) = self.then {
            empty = empty.then(then);
        }
        if let Some(r) = self.retry {
            empty = empty.action(retry(&selector, r, stacked, cx));
        }
        for action in self.actions {
            empty = empty.action(action);
        }
        match self.form {
            Form::Card { first, last } => empty.in_card(first, last),
            Form::Boxed => empty.boxed(),
            Form::Whole { fill: false } => empty.whole(),
            Form::Whole { fill: true } => empty.fill(),
            Form::Quiet => empty.quiet(),
            Form::Dense => empty.dense(),
            Form::Line => empty.line(),
            Form::Tile => empty.tile(),
            Form::Viewer => empty.viewer(),
            Form::InRow => empty.in_row(),
            Form::Row | Form::Bar | Form::Note | Form::Like(_) => empty,
        }
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::{Context, Render, TestAppContext, VisualTestContext, size};

    use super::*;
    use crate::theme::{Appearance, Theme};

    struct View {
        busy: bool,
        tried: Option<&'static str>,
        whole: bool,
        pressed: Rc<Cell<usize>>,
    }

    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let pressed = self.pressed.clone();
            let piece = CouldntLoad::new("list-failed", "Couldn’t load the list.")
                .then("Check your connection.")
                .on_retry(move |_, _, _| pressed.set(pressed.get() + 1))
                .retrying(self.busy)
                .tried(self.tried);
            div().size_full().child(if self.whole { piece.whole() } else { piece })
        }
    }

    fn open(cx: &mut TestAppContext, view: View) -> (gpui::Entity<View>, &mut VisualTestContext) {
        cx.update(|cx| Theme::init(Appearance::Light, cx));
        let (entity, cx) = cx.add_window_view(|_, _| view);
        cx.simulate_resize(size(px(600.), px(400.)));
        cx.run_until_parked();
        (entity, cx)
    }

    #[gpui::test]
    fn try_again_reads_again_and_turns_while_it_runs(cx: &mut TestAppContext) {
        let pressed = Rc::new(Cell::new(0));
        let (view, cx) = open(cx, View { busy: false, tried: None, whole: false, pressed: pressed.clone() });
        assert!(cx.debug_bounds("list-failed-words").is_some());
        let button = cx.debug_bounds("list-failed-retry").expect("Try Again");
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        assert_eq!(pressed.get(), 1);
        view.update(cx, |v, cx| { v.busy = true; cx.notify(); });
        cx.run_until_parked();
        assert!(cx.debug_bounds("list-failed-retry").is_none(), "nothing to press while it runs");
        assert!(cx.debug_bounds("list-failed-refreshing").is_some());
        assert!(cx.debug_bounds("list-failed-spinner").is_some());
    }

    #[gpui::test]
    fn a_failed_try_says_so_beside_or_over_it(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, View { busy: false, tried: Some("Tried just now"), whole: false, pressed: Rc::default() });
        let (tried, button) = (cx.debug_bounds("list-failed-tried").expect("tried"), cx.debug_bounds("list-failed-retry").expect("button"));
        assert!(tried.right() <= button.left(), "beside the words: before the button");
        view.update(cx, |v, cx| { v.whole = true; cx.notify(); });
        cx.run_until_parked();
        let (tried, button) = (cx.debug_bounds("list-failed-tried").expect("tried"), cx.debug_bounds("list-failed-retry").expect("button"));
        assert!(tried.bottom() <= button.top(), "filling a view: over the button");
    }
}
