//! A group's two other pieces, beside its rows ([`crate::row::ListRow`]): the heading every group
//! of rows has, and what's there when there's nothing.
//!
//! - [`ListHeader`]: its title, how many beside it, and at its end what acts on the whole group
//!   (an Add…) on one 28 px line, then a line of words under it. A card of rows never floats
//!   without one: the header says what the rows are.
//! - [`Empty`]: what's so, then what can be done: its actions, or its words say where. It's also
//!   what says something can't be done from here, with what can be done instead; never a
//!   disabled button alone. In a list it's a row of its own (in a card or not); a list with nothing
//!   in it at all is a dashed box of its own ([`Empty::boxed`]); filling a view, it's centred
//!   ([`Empty::whole`]); filling its room quietly, smaller ([`Empty::quiet`]: a side panel, a new
//!   conversation).
//!   In a dense list (the sidebar, a menu) it's one quiet line at the rows' size ([`Empty::dense`]).
//!   One of a page's views with nothing in it yet says so where its rows would start
//!   ([`Empty::page`]).
//!   On a page, under what it's about, it's a quiet line ([`Empty::line`]); in a picture's or a
//!   file's place, a sunken tile ([`Empty::tile`]); over a picture in the viewer, whose chrome is
//!   dark in every theme, a dark box ([`Empty::viewer`]); in a list whose rows are all one height
//!   (a file tree), one line cut off at the row's height ([`Empty::in_row`]).
//!   A read that failed is [`crate::state::CouldntLoad`], drawn in these same forms.

use gpui::{AnyElement, App, ElementId, InteractiveElement, IntoElement, StatefulInteractiveElement as _, ParentElement, RenderOnce, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::{
    icon::{Icon, IconName, IconSize, Mark},
    row::{CardCorners as _, card_piece},
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

/// A group's header: over its card (or its rows), with space above it to set it off from the
/// group before.
#[derive(IntoElement)]
pub struct ListHeader {
    id: ElementId,
    selector: Option<String>,
    mark: Option<Mark>,
    title: SharedString,
    count: Option<SharedString>,
    meta: Option<SharedString>,
    end_slot: Vec<AnyElement>,
    /// Over ruled rows; whether it's the page's first.
    ruled: Option<bool>,
}

impl ListHeader {
    /// A header always has its title: a group's rows are drawn under one.
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self { id: id.into(), selector: None, mark: None, title: title.into(), count: None, meta: None, end_slot: Vec::new(), ruled: None }
    }

    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// Over rows on the page itself ([`crate::ListRow::ruled`]), which keep their own room above
    /// them. `first`: nothing of the page's is over it.
    pub fn ruled(mut self, first: bool) -> Self {
        self.ruled = Some(first);
        self
    }

    /// Whose its rows all are (a coding agent's mark), once before its title, not on each of them.
    pub fn mark(mut self, mark: impl Into<Option<Mark>>) -> Self {
        self.mark = mark.into();
        self
    }

    /// How many, beside its title.
    pub fn count(mut self, count: impl Into<SharedString>) -> Self {
        self.count = Some(count.into());
        self
    }

    /// A line of words under its title.
    pub fn meta(mut self, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        if !words.is_empty() {
            self.meta = Some(words);
        }
        self
    }

    /// What acts on the whole group, at its end.
    pub fn end_slot(mut self, element: impl IntoElement) -> Self {
        self.end_slot.push(element.into_any_element());
        self
    }
}

impl RenderOnce for ListHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.selector.unwrap_or_else(|| format!("{}", self.id));
        let count_selector = format!("{selector}-count");
        let mark_selector = format!("{selector}-mark");
        let meta_selector = format!("{selector}-meta");
        div()
            .id(self.id)
            .debug_selector(move || selector)
            .pt(if self.ruled == Some(true) { space::S4 } else { space::S6 })
            .when(self.ruled.is_none(), |d| d.pb(space::S2))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .children(self.mark.map(|mark| div().debug_selector(move || mark_selector).flex().flex_none().child(mark.icon_size(IconSize::Nav))))
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(self.title))
                    .children(self.count.map(|count| div().debug_selector(move || count_selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(count)))
                    .child(div().flex_1())
                    .children(self.end_slot),
            )
            .children(self.meta.map(|meta| div().debug_selector(move || meta_selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(meta)))
    }
}

/// Where it's drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Form {
    /// A row of a list, or the whole list's place (not in a card).
    Row,
    /// A card of its own, or its last row.
    Card { first: bool, last: bool },
    /// A list with nothing in it at all: a dashed box.
    Boxed,
    /// Filling a view, centred; `fill`: taking the rest of its column's height.
    Whole { fill: bool },
    /// Filling its room quietly, smaller.
    Quiet,
    /// One quiet line in a dense list.
    Dense,
    /// A line of words on a page, under what it's about.
    Line,
    /// In a page's place, from the left, what can be done under the words.
    Page,
    Reason,
    /// In a picture's or a file's place, filling the room kept for it.
    Tile,
    /// Over a picture opened in the viewer: a dark box of its own.
    Viewer,
    /// One line in a row of a list whose rows are all one height (a file tree).
    InRow,
}

/// What's there when there's nothing, or when it can't be done from here.
///
/// Its words follow one capitals rule: filling a view or its room ([`Self::whole`],
/// [`Self::fill`], [`Self::quiet`]) they're a title, in Title Case with no full stop ("Nothing in
/// the Library Yet"); in every other form, and in [`Self::then`], they're a sentence, capital
/// first ("No sessions yet."). The test in `titles.rs` holds the titles to it.
#[derive(IntoElement)]
pub struct Empty {
    id: ElementId,
    selector: Option<String>,
    icon: Option<IconName>,
    face: Option<AnyElement>,
    words: SharedString,
    then: Option<SharedString>,
    then_selector: Option<String>,
    actions: Vec<AnyElement>,
    notes: Vec<AnyElement>,
    busy: bool,
    warning: bool,
    form: Form,
}

impl Empty {
    /// What's so ("No sessions older than 90 days.").
    pub fn new(id: impl Into<ElementId>, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), selector: None, icon: None, face: None, words: words.into(), then: None, then_selector: None, actions: Vec::new(), notes: Vec::new(), busy: false, warning: false, form: Form::Row }
    }

    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Filling its room quietly: whose room it is, over its words.
    pub fn face(mut self, face: impl IntoElement) -> Self {
        self.face = Some(face.into_any_element());
        self
    }

    /// What can be done, or why, under it.
    pub fn then(mut self, then: impl Into<SharedString>) -> Self {
        let then: SharedString = then.into();
        if !then.is_empty() {
            self.then = Some(then);
        }
        self
    }

    /// What its [`Self::then`] line is found by in tests (`{selector}-then` unless given).
    pub fn then_selector(mut self, selector: impl Into<String>) -> Self {
        self.then_selector = Some(selector.into());
        self
    }

    /// What can be done, as buttons at its end (under it, filling a view).
    pub fn action(mut self, element: impl IntoElement) -> Self {
        self.actions.push(element.into_any_element());
        self
    }

    /// Filling a whole view: what's under way now (an update, reaching a computer again). A
    /// spinner takes its mark's place, and it has no actions till it's done.
    pub fn busy(mut self, busy: bool) -> Self {
        self.busy = busy;
        self
    }

    /// Filling a whole view: it failed, or has waited long. Its mark in the warning colour.
    pub fn warning(mut self, warning: bool) -> Self {
        self.warning = warning;
        self
    }

    /// Filling a whole view: something said under its words, before its actions (why what was
    /// asked last didn't go, as a [`crate::Notice`]).
    pub fn note(mut self, note: impl IntoElement) -> Self {
        self.notes.push(note.into_any_element());
        self
    }

    /// Filling a whole view, centred.
    pub fn whole(mut self) -> Self {
        self.form = Form::Whole { fill: false };
        self
    }

    /// Filling its room quietly, centred: its words smaller, with no mark. For a side panel (a
    /// page's 24 px title would crowd it) and a view where it's ordinary (a new conversation).
    /// Fills its column's height.
    pub fn quiet(mut self) -> Self {
        self.form = Form::Quiet;
        self
    }

    /// Filling a whole view, it takes the rest of its column's height, its words in the middle.
    pub fn fill(mut self) -> Self {
        self.form = Form::Whole { fill: true };
        self
    }

    /// In a dense list (the sidebar, a panel's list, a menu, a picker): one quiet line at its rows'
    /// own size, rather than a card row's roomier one.
    pub fn dense(mut self) -> Self {
        self.form = Form::Dense;
        self
    }

    /// A list with nothing in it at all: a dashed box of its own, its words centred, its actions
    /// under them.
    pub fn boxed(mut self) -> Self {
        self.form = Form::Boxed;
        self
    }

    /// A card of its own, or its last row: whether it's the card's first and last.
    pub fn in_card(mut self, first: bool, last: bool) -> Self {
        self.form = Form::Card { first, last };
        self
    }

    /// A line of words on a page, under what it's about (a page's note, a section with nothing in
    /// it): small and quiet, no surface, set off from what's over it.
    pub fn line(mut self) -> Self {
        self.form = Form::Line;
        self
    }

    /// One of a page's views with nothing in it yet: what's so, what will be there, and what can be
    /// done, one under the other from the left, where its rows would start.
    pub fn page(mut self) -> Self {
        self.form = Form::Page;
        self
    }

    /// Why a control is unavailable. In a row, add the info icon. Under a full-width
    /// field, leave a little more space and align the words with the field.
    pub fn reason(mut self) -> Self {
        self.form = Form::Reason;
        self
    }

    /// In a picture's or a file's place (in a conversation, an attachment): a quiet sunken tile
    /// filling the room kept for it, its mark, its words and its actions centred. Its corners are
    /// a picture's own, so what's drawn there later takes its place exactly.
    pub fn tile(mut self) -> Self {
        self.form = Form::Tile;
        self
    }

    /// One line in a row of a list whose rows are all one height (a file tree): its mark, its
    /// words cut off at the end rather than wrapped, its actions at the end, at the row's own
    /// height (it fills it). Its padding is the row's (the tree's indent), so it's the caller's.
    pub fn in_row(mut self) -> Self {
        self.form = Form::InRow;
        self
    }

    /// Over a picture opened in the viewer, whose chrome stays dark in every theme: a dark box of
    /// its own, hugging its mark, words and actions. A click on it stays on it (it doesn't close
    /// the viewer).
    pub fn viewer(mut self) -> Self {
        self.form = Form::Viewer;
        self
    }
}

impl RenderOnce for Empty {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.selector.unwrap_or_else(|| format!("{}", self.id));
        let words_selector = format!("{selector}-words");
        let then_selector = self.then_selector.unwrap_or_else(|| format!("{selector}-then"));
        let actions = if self.busy { Vec::new() } else { self.actions };
        let busy_id = SharedString::from(format!("{selector}-busy"));
        let notes = self.notes;
        match self.form {
            Form::Dense => div()
                .id(self.id)
                .debug_selector(move || selector)
                .w_full()
                .px(space::S2)
                .py(space::S1_5)
                .flex()
                .items_center()
                .gap(space::S2)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(self.words))
                        .children(self.then.map(|then| div().debug_selector(move || then_selector).text_ui(TypeSize::Caption).text_color(c.text_faint).child(then))),
                )
                .when(!actions.is_empty(), |d| d.child(div().flex().flex_none().items_center().gap(space::S2).children(actions)))
                .into_any_element(),
            Form::InRow => div()
                .id(self.id)
                .debug_selector(move || selector)
                .w_full()
                .h_full()
                .flex()
                .items_center()
                .gap(space::S1_5)
                .text_ui(TypeSize::Caption)
                .children(self.icon.map(|icon| Icon::new(icon).size(IconSize::Nav).color(c.text_faint)))
                .child(div().debug_selector(move || words_selector).flex_1().min_w_0().truncate().text_color(c.text_muted).child(self.words))
                .when(!actions.is_empty(), |d| d.child(div().flex().flex_none().items_center().gap(space::S1).children(actions)))
                .into_any_element(),
            Form::Reason => div()
                .id(self.id)
                .debug_selector(move || selector)
                .pt(if self.icon.is_some() { space::S0_5 } else { space::S2 })
                .flex()
                .items_start()
                .gap(space::S1)
                .text_ui(TypeSize::Small)
                .text_color(c.text_faint)
                .children(self.icon.map(|icon| div().pt(space::S0_5).child(Icon::new(icon).size(IconSize::Nav).color(c.text_faint))))
                .child(div().flex_1().min_w_0().child(self.words))
                .into_any_element(),
            Form::Line => div()
                .id(self.id)
                .debug_selector(move || selector)
                .w_full()
                .pt(space::S4)
                .flex()
                .items_start()
                .gap(space::S2)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(space::S0_5)
                        .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(self.words))
                        .children(self.then.map(|then| div().debug_selector(move || then_selector).text_ui(TypeSize::Small).text_color(c.text_faint).child(then))),
                )
                .when(!actions.is_empty(), |d| d.child(div().flex().flex_none().items_center().gap(space::S2).children(actions)))
                .into_any_element(),
            Form::Page => div()
                .id(self.id)
                .debug_selector(move || selector)
                .w_full()
                .max_w(px(520.))
                .pt(space::S8)
                .flex()
                .flex_col()
                .items_start()
                .gap(space::S1)
                .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Body).medium().text_color(c.text).child(self.words))
                .children(self.then.map(|then| div().debug_selector(move || then_selector).text_ui(TypeSize::Body).text_color(c.text_muted).child(then)))
                .when(!actions.is_empty(), |d| d.child(div().pt(space::S2).flex().flex_wrap().gap(space::S2).children(actions)))
                .into_any_element(),
            Form::Quiet => div()
                .id(self.id)
                .debug_selector(move || selector)
                .flex_1()
                .h_full()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(space::S1)
                .px(space::S5)
                .text_center()
                .child(div().debug_selector(move || words_selector).flex().flex_col().items_center().gap(space::S3).text_ui(TypeSize::Small).medium()
                    .text_color(if self.face.is_some() { c.text } else { c.text_muted }).children(self.face).child(self.words))
                .children(self.then.map(|then| div().debug_selector(move || then_selector).max_w(px(420.)).text_ui(TypeSize::Caption).text_color(c.text_faint).child(then)))
                .when(!actions.is_empty(), |d| d.child(div().pt(space::S2).flex().flex_wrap().justify_center().gap(space::S2).children(actions)))
                .into_any_element(),
            Form::Whole { fill } => div()
                .id(self.id)
                .debug_selector(move || selector)
                .w_full()
                .when(fill, |d| d.flex_1().h_full().min_h_0().justify_center())
                .flex()
                .flex_col()
                .items_center()
                .gap(space::S2)
                .px(space::S5)
                .py(space::S8)
                .text_center()
                .children(if self.busy {
                    Some(crate::small::spinner(busy_id, IconSize::Card, c.text_muted).into_any_element())
                } else {
                    self.icon.map(|icon| Icon::new(icon).size(IconSize::Card).color(if self.warning { c.warning } else { c.icon }).into_any_element())
                }
                .map(|mark| div().mb(space::S1).flex().items_center().justify_center().size(px(48.)).rounded(radius::PILL).bg(c.sunken).child(mark)))
                .child(div().debug_selector(move || words_selector).max_w(px(480.)).text_ui(TypeSize::Title).medium().text_color(c.text).child(self.words))
                .children(self.then.map(|then| div().debug_selector(move || then_selector).max_w(px(420.)).text_ui(TypeSize::Body).text_color(c.text_muted).child(then)))
                .children(notes.into_iter().map(|note| div().max_w(px(420.)).text_left().child(note)))
                .when(!actions.is_empty(), |d| d.child(div().pt(space::S2).flex().gap(space::S2).children(actions)))
                .into_any_element(),
            Form::Boxed => div()
                .id(self.id)
                .debug_selector(move || selector)
                .w_full()
                .p(space::S4)
                .flex()
                .flex_col()
                .items_center()
                .gap(space::S1)
                .text_center()
                .rounded(radius::POPOVER)
                .border_1()
                .border_dashed()
                .border_color(c.border_strong)
                .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(self.words))
                .children(self.then.map(|then| div().debug_selector(move || then_selector).max_w(px(480.)).text_ui(TypeSize::Small).text_color(c.text_faint).child(then)))
                .when(!actions.is_empty(), |d| d.child(div().pt(space::S2).flex().flex_wrap().justify_center().gap(space::S2).children(actions)))
                .into_any_element(),
            Form::Tile => div()
                .id(self.id)
                .debug_selector(move || selector)
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(space::S1_5)
                .p(space::S3)
                .rounded(TILE_CORNERS)
                .bg(c.sunken)
                .text_center()
                .children(self.icon.map(|icon| Icon::new(icon).size(IconSize::Card).color(c.text_faint)))
                .child(div().debug_selector(move || words_selector).max_w_full().text_ui(TypeSize::Caption).text_color(c.text_muted).line_clamp(3).child(self.words))
                .children(self.then.map(|then| div().debug_selector(move || then_selector).max_w_full().text_ui(TypeSize::Caption).text_color(c.text_faint).line_clamp(2).child(then)))
                .when(!actions.is_empty(), |d| d.child(div().flex().flex_wrap().justify_center().gap(space::S2).children(actions)))
                .into_any_element(),
            Form::Viewer => {
                let v = &c.viewer;
                div()
                    .id(self.id)
                    .debug_selector(move || selector)
                    .px(space::S5)
                    .py(space::S4)
                    .rounded(radius::CARD)
                    .bg(v.pill)
                    .border_1()
                    .border_color(v.ink.opacity(0.14))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(space::S2)
                    .text_center()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .children(self.icon.map(|icon| Icon::new(icon).size(IconSize::Card).color(v.text_muted)))
                    .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Body).text_color(v.text).child(self.words))
                    .children(self.then.map(|then| div().debug_selector(move || then_selector).max_w(px(420.)).text_ui(TypeSize::Small).text_color(v.text_muted).child(then)))
                    .when(!actions.is_empty(), |d| d.child(div().flex().gap(space::S2).children(actions)))
                    .into_any_element()
            }
            Form::Row | Form::Card { .. } => {
                let card = match self.form {
                    Form::Card { first, last } => Some((first, last)),
                    _ => None,
                };
                let last = card.is_some_and(|(_, last)| last);
                let inner = div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .py(space::S4)
                    .when(card.is_some() && !last, |d| d.border_b_1().border_color(c.border))
                    .children(self.icon.map(|icon| div().flex_none().w(px(28.)).flex().justify_center().child(Icon::new(icon).size(IconSize::Nav).color(c.text_muted))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S0_5)
                            .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Body).text_color(c.text_muted).child(self.words))
                            .children(self.then.map(|then| div().debug_selector(move || then_selector).text_ui(TypeSize::Small).text_color(c.text_faint).child(then))),
                    )
                    .when(!actions.is_empty(), |d| d.child(div().flex().flex_none().items_center().gap(space::S2).children(actions)));
                let outer = match card {
                    Some((first, last)) => card_piece(first, last, cx).card_corners(first, last).px(space::S5),
                    None => div().w_full(),
                };
                outer.id(self.id).debug_selector(move || selector).child(inner).into_any_element()
            }
        }
    }
}

/// A tile's corners: a picture's own in a conversation, so the picture drawn in its place later
/// sits exactly where the tile was.
pub const TILE_CORNERS: gpui::Pixels = radius::NAV;
