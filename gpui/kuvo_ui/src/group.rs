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
//!   A read that failed is [`crate::state::CouldntLoad`], drawn in these same forms.

use gpui::{AnyElement, App, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::{
    icon::{Icon, IconName, IconSize},
    row::{CardCorners as _, card_piece},
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

/// A group's header: over its card (or its rows), with space above it to set it off from the
/// group before.
#[derive(IntoElement)]
pub struct ListHeader {
    id: ElementId,
    selector: Option<String>,
    title: SharedString,
    count: Option<SharedString>,
    meta: Option<SharedString>,
    end_slot: Vec<AnyElement>,
}

impl ListHeader {
    /// A header always has its title: a group's rows are drawn under one.
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self { id: id.into(), selector: None, title: title.into(), count: None, meta: None, end_slot: Vec::new() }
    }

    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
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
        div()
            .id(self.id)
            .debug_selector(move || selector)
            .pt(space::S6)
            .pb(space::S2)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(self.title))
                    .children(self.count.map(|count| div().debug_selector(move || count_selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(count)))
                    .child(div().flex_1())
                    .children(self.end_slot),
            )
            .children(self.meta.map(|meta| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(meta)))
    }
}

/// What's there when there's nothing, or when it can't be done from here.
#[derive(IntoElement)]
pub struct Empty {
    id: ElementId,
    selector: Option<String>,
    icon: Option<IconName>,
    words: SharedString,
    then: Option<SharedString>,
    actions: Vec<AnyElement>,
    whole: bool,
    quiet: bool,
    fill: bool,
    dense: bool,
    boxed: bool,
    card: Option<(bool, bool)>,
}

impl Empty {
    /// What's so ("No sessions older than 90 days.").
    pub fn new(id: impl Into<ElementId>, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), selector: None, icon: None, words: words.into(), then: None, actions: Vec::new(), whole: false, quiet: false, fill: false, dense: false, boxed: false, card: None }
    }

    pub fn selector(mut self, selector: impl Into<String>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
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

    /// What can be done, as buttons at its end (under it, filling a view).
    pub fn action(mut self, element: impl IntoElement) -> Self {
        self.actions.push(element.into_any_element());
        self
    }

    /// Filling a whole view, centred.
    pub fn whole(mut self) -> Self {
        self.whole = true;
        self
    }

    /// Filling its room quietly, centred: its words smaller, with no mark. For a side panel (a
    /// page's 24 px title would crowd it) and a view where it's ordinary (a new conversation).
    /// Fills its column's height.
    pub fn quiet(mut self) -> Self {
        self.whole = true;
        self.quiet = true;
        self.fill = true;
        self
    }

    /// Filling a whole view, it takes the rest of its column's height, its words in the middle.
    pub fn fill(mut self) -> Self {
        self.whole = true;
        self.fill = true;
        self
    }

    /// In a dense list (the sidebar, a panel's list, a menu, a picker): one quiet line at its rows'
    /// own size, rather than a card row's roomier one.
    pub fn dense(mut self) -> Self {
        self.dense = true;
        self
    }

    /// A list with nothing in it at all: a dashed box of its own, its words centred, its actions
    /// under them.
    pub fn boxed(mut self) -> Self {
        self.boxed = true;
        self
    }

    /// A card of its own, or its last row: whether it's the card's first and last.
    pub fn in_card(mut self, first: bool, last: bool) -> Self {
        self.card = Some((first, last));
        self
    }
}

impl RenderOnce for Empty {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.selector.unwrap_or_else(|| format!("{}", self.id));
        let words_selector = format!("{selector}-words");
        if self.dense {
            return div()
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
                        .children(self.then.map(|then| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(then))),
                )
                .when(!self.actions.is_empty(), |d| d.child(div().flex().flex_none().items_center().gap(space::S2).children(self.actions)))
                .into_any_element();
        }
        if self.quiet {
            return div()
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
                .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(self.words))
                .children(self.then.map(|then| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(then)))
                .when(!self.actions.is_empty(), |d| d.child(div().pt(space::S2).flex().flex_wrap().justify_center().gap(space::S2).children(self.actions)))
                .into_any_element();
        }
        if self.whole {
            return div()
                .id(self.id)
                .debug_selector(move || selector)
                .w_full()
                .when(self.fill, |d| d.flex_1().h_full().min_h_0().justify_center())
                .flex()
                .flex_col()
                .items_center()
                .gap(space::S2)
                .px(space::S5)
                .py(space::S8)
                .text_center()
                .children(self.icon.map(|icon| div().mb(space::S1).flex().items_center().justify_center().size(px(48.)).rounded(radius::PILL).bg(c.sunken).child(Icon::new(icon).size(IconSize::Card).color(c.icon))))
                .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Title).medium().text_color(c.text).child(self.words))
                .children(self.then.map(|then| div().max_w(px(420.)).text_ui(TypeSize::Body).text_color(c.text_muted).child(then)))
                .when(!self.actions.is_empty(), |d| d.child(div().pt(space::S2).flex().gap(space::S2).children(self.actions)))
                .into_any_element();
        }
        if self.boxed {
            return div()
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
                .children(self.then.map(|then| div().max_w(px(480.)).text_ui(TypeSize::Small).text_color(c.text_faint).child(then)))
                .when(!self.actions.is_empty(), |d| d.child(div().pt(space::S2).flex().flex_wrap().justify_center().gap(space::S2).children(self.actions)))
                .into_any_element();
        }
        let last = self.card.is_some_and(|(_, last)| last);
        let inner = div()
            .flex()
            .items_center()
            .gap(space::S3)
            .py(space::S4)
            .when(self.card.is_some() && !last, |d| d.border_b_1().border_color(c.border))
            .children(self.icon.map(|icon| div().flex_none().w(px(28.)).flex().justify_center().child(Icon::new(icon).size(IconSize::Nav).color(c.text_muted))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(div().debug_selector(move || words_selector).text_ui(TypeSize::Body).text_color(c.text_muted).child(self.words))
                    .children(self.then.map(|then| div().text_ui(TypeSize::Small).text_color(c.text_faint).child(then))),
            )
            .when(!self.actions.is_empty(), |d| d.child(div().flex().flex_none().items_center().gap(space::S2).children(self.actions)));
        let outer = match self.card {
            Some((first, last)) => card_piece(first, last, cx).card_corners(first, last).px(space::S5),
            None => div().w_full(),
        };
        outer.id(self.id).debug_selector(move || selector).child(inner).into_any_element()
    }
}
