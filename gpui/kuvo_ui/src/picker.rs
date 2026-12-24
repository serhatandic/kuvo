//! A searchable picker list: a search at its top, its choices under it (in groups where they have
//! headings), one highlighted for the keyboard, what's picked checked. For picking from more than a
//! menu holds (a label, who an item is for, a model): typing narrows it.
//!
//! It draws; its owner keeps what's typed, which choice is highlighted and what picking does. Put
//! the keys on it as on a `div` (it's an element of its own): Up and Down move the highlight
//! ([`PickerItem::on_hover`] moves it with the pointer too), Return picks, Escape closes.
//!
//! Its states: choices, one highlighted; nothing matching or nothing yet ([`PickerList::empty`]:
//! the shared empty line); still reading ([`PickerList::loading`]); couldn't read
//! ([`PickerList::failed`]); more than fit (the last ones fade, so it's seen that it scrolls).
//!
//! A search over everything ([`PickerList::roomy`]) has taller rows with a face before each, what
//! was typed bold in what it found ([`PickerItem::found`]), and quiet rows between
//! ([`PickerItem::quiet`]). [`PickerList::spoken`] says the list and its rows to a screen reader,
//! which follows the highlight while the keyboard stays in the search.
//!
//! A list of hundreds ([`PickerList::rows`]) draws only the rows in sight, its headings rows of
//! their own ([`PickerItem::heading`]), the one over what's in sight kept at its top
//! ([`PickerList::headings`]); choices that are always there ([`PickerList::under`]) stay
//! in view under it.
//!
//! (The usual picker: a query editor over a list whose highlighted row follows the keyboard and
//! the pointer, the delegate's state outside it. Kuvo's owner is the view that opens it, so the
//! picker is an element rather than a view with a delegate; its rows are 30 px, the popover's
//! surface, the highlight the hover wash with its words kept readable on it.)

use std::{ops::Range, rc::Rc};

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Div, ElementId, InteractiveElement, Interactivity, IntoElement, ParentElement as _, Pixels, Point,
    ListSizingBehavior, RenderOnce, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, UniformListDecoration, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, relative, uniform_list,
};

use crate::{
    group::Empty,
    icon::{Icon, IconName},
    path::EndKept,
    popover::{CARD_INSET, ROW_SIDE, Raised as _},
    small::LoadingLabel,
    state::CouldntLoad,
    theme::{APCA_BODY, APCA_FAINT, ActiveTheme, StyledType, TypeSize, ensure_minimum_contrast, radius, scaled, space},
};

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type OnHover = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// Keeps the heading of the rows in sight at the top of a list drawn as it scrolls; the next one
/// pushes it out.
struct HeadingKept {
    /// Each heading's row and words, in order.
    headings: Vec<(usize, SharedString)>,
    id: SharedString,
}

impl UniformListDecoration for HeadingKept {
    fn compute(&self, visible: Range<usize>, bounds: Bounds<Pixels>, scroll: Point<Pixels>, row: Pixels, _: usize, _: &mut Window, cx: &mut App) -> AnyElement {
        let above = self.headings.iter().rposition(|(at, _)| *at <= visible.start).filter(|_| scroll.y < px(0.));
        let Some(at) = above else { return div().into_any_element() };
        let c = &cx.theme().colors;
        let pushed = self.headings.get(at + 1).map_or(px(0.), |(next, _)| (row * *next as f32 + scroll.y - row).min(px(0.)));
        // (Laid out from the first row, which has scrolled away; over the list's own edge too.)
        div()
            .size_full()
            .child(
                div().absolute().top(pushed - scroll.y - CARD_INSET).left_0().w(bounds.size.width).h(row + CARD_INSET).pt(CARD_INSET).bg(c.elevated).occlude()
                    .child(PickerItem::heading(self.id.clone(), self.headings[at].1.clone())),
            )
            .into_any_element()
    }
}

type RowAt = Box<dyn Fn(usize, &mut Window, &mut App) -> PickerItem>;

/// The height of a choice's row (at the text size picked: [`scaled`]).
pub const PICKER_ROW: Pixels = px(30.);

/// The height of a row in a [`PickerList::roomy`] list, and of the search over it.
pub const ROOMY_ROW: Pixels = px(38.);
pub const ROOMY_SEARCH: Pixels = px(48.);

/// The height of a picker's header, the line under it at its foot: a search over its choices
/// ([`crate::SearchField::header`]), or a column's title beside it, so their lines are one
/// (at the text size picked: [`scaled`]).
pub const PICKER_HEADER: Pixels = px(44.);

/// One column of a picker, above its choices. The divider is part of the scaled height.
pub fn picker_header(id: &str, content: impl IntoElement, accented: bool) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .h(scaled(PICKER_HEADER))
        .child(div().flex().flex_1().min_h_0().items_center().child(content))
        .child(crate::Divider::horizontal().accented(accented).selector(format!("{id}-divider")))
}

/// One choice in a [`PickerList`], or a row of a list drawn as it scrolls.
#[derive(IntoElement)]
pub struct PickerItem {
    id: SharedString,
    label: SharedString,
    leading: Option<Box<dyn FnOnce(gpui::Hsla) -> AnyElement>>,
    detail: Option<SharedString>,
    header: Option<SharedString>,
    checked: bool,
    checked_selector: Option<SharedString>,
    number: Option<usize>,
    line: Option<SharedString>,
    line_selector: Option<SharedString>,
    trailing: Vec<AnyElement>,
    label_selector: Option<SharedString>,
    detail_selector: Option<SharedString>,
    highlighted: bool,
    end_kept: bool,
    found: [Vec<Range<usize>>; 3],
    quiet: bool,
    heading: bool,
    roomy: bool,
    spoken: Option<(usize, usize)>,
    on_click: Option<OnClick>,
    on_hover: Option<OnHover>,
}

impl PickerItem {
    /// A choice found by tests as `id`.
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            leading: None,
            detail: None,
            header: None,
            checked: false,
            checked_selector: None,
            number: None,
            line: None,
            line_selector: None,
            trailing: Vec::new(),
            label_selector: None,
            detail_selector: None,
            highlighted: false,
            end_kept: false,
            found: Default::default(),
            quiet: false,
            heading: false,
            roomy: false,
            spoken: None,
            on_click: None,
            on_hover: None,
        }
    }

    /// A heading that is a row of its own, as tall as the others: in a list drawn as it scrolls
    /// ([`PickerList::rows`]), where every row has one height.
    pub fn heading(id: impl Into<SharedString>, words: impl Into<SharedString>) -> Self {
        Self { heading: true, quiet: true, ..Self::new(id, words) }
    }

    /// Its place among the choices and how many there are, for a screen reader, where its list is
    /// drawn as it scrolls and can't count them itself.
    pub fn place(mut self, place: usize, of: usize) -> Self {
        self.spoken = Some((place, of));
        self
    }

    /// Before its words: a mark, a face, an icon.
    pub fn leading(mut self, leading: impl IntoElement + 'static) -> Self {
        self.leading = Some(Box::new(move |_| leading.into_any_element()));
        self
    }

    /// Before its words, drawn in the colour an icon has on its row (darker while highlighted).
    pub fn leading_icon(mut self, icon: IconName) -> Self {
        self.leading = Some(Box::new(move |color| div().flex().flex_none().items_center().justify_center().size(px(16.)).child(Icon::new(icon).color(color)).into_any_element()));
        self
    }

    /// After its words, fainter (a count, a shortcut).
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// A heading over it: the first of a group.
    pub fn header(mut self, header: impl Into<SharedString>) -> Self {
        self.header = Some(header.into());
        self
    }

    /// Picked already: a check at its end.
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// The debug selector of its check, for a test that reads what's picked.
    pub fn checked_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.checked_selector = Some(selector.into());
        self
    }

    /// The number that picks it (1 to 9), at its end.
    pub fn number(mut self, number: usize) -> Self {
        self.number = (1..=9).contains(&number).then_some(number);
        self
    }

    /// A line under its words, quieter (what was found in it, the account it's for). The row
    /// grows to hold it.
    pub fn line(mut self, line: impl Into<SharedString>) -> Self {
        let line: SharedString = line.into();
        self.line = (!line.is_empty()).then_some(line);
        self
    }

    /// The debug selector of the line under its words; where its end is kept ([`PickerItem::end_kept`]),
    /// `{selector}-first` and `{selector}-rest` are its two parts.
    pub fn line_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.line_selector = Some(selector.into());
        self
    }

    /// At its very end: a control of its own (a star), a key that picks it, the mark that it
    /// opens a next step.
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing.push(trailing.into_any_element());
        self
    }

    /// The debug selector of its words, for a test that reads or measures them.
    pub fn label_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.label_selector = Some(selector.into());
        self
    }

    /// The debug selector of its detail.
    pub fn detail_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.detail_selector = Some(selector.into());
        self
    }

    /// The keyboard is on it. A [`PickerList`] sets this from its own highlight; a list drawn as
    /// it scrolls (too long to draw whole) sets it on each row it draws.
    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    /// Its label, detail and line said as "first · rest" (an account's plan and login): the first
    /// part is cut before the rest ([`EndKept`]).
    pub fn end_kept(mut self) -> Self {
        self.end_kept = true;
        self
    }

    /// Where what was typed is in its words, its line and its detail: bold there.
    pub fn found(mut self, label: Vec<Range<usize>>, line: Vec<Range<usize>>, detail: Vec<Range<usize>>) -> Self {
        self.found = [label, line, detail];
        self
    }

    /// Not a choice: words between them (how many more there are), which the highlight passes by.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// The pointer came onto it (`true`) or left: the owner moves its highlight here.
    pub fn on_hover(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for PickerItem {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let item = self;
        if item.heading {
            let selector = item.id.clone();
            return div()
                .id(ElementId::Name(item.id))
                .debug_selector(move || selector.to_string())
                .flex()
                .flex_none()
                .w_full()
                .h(scaled(PICKER_ROW))
                .items_end()
                .px(ROW_SIDE)
                .pb(space::S1)
                .text_ui(TypeSize::Caption)
                .text_color(c.text_faint)
                .child(div().min_w_0().truncate().child(item.label))
                .into_any_element();
        }
        let on = item.highlighted;
        // (Its words, marks and detail kept readable on the highlight.)
        let row_bg = on.then(|| c.elevated.blend(c.hover));
        let label_color = row_bg.map_or(c.text, |bg| ensure_minimum_contrast(c.text, bg, APCA_BODY));
        let muted_color = row_bg.map_or(c.text_muted, |bg| ensure_minimum_contrast(c.text_muted, bg, APCA_FAINT));
        let faint_color = row_bg.map_or(c.text_faint, |bg| ensure_minimum_contrast(c.text_faint, bg, APCA_FAINT));
        let icon_color = row_bg.map_or(c.icon, |bg| ensure_minimum_contrast(c.icon, bg, APCA_FAINT));
        let selector = item.id.clone();
        // (Where its owner doesn't move the highlight with the pointer, the pointer gets the wash.)
        let washes = item.on_hover.is_none() && item.on_click.is_some() && !on;
        let two_lines = item.line.is_some();
        let roomy = item.roomy;
        let [found_label, found_line, found_detail] = item.found;
        let label_color = if item.quiet { faint_color } else { label_color };
        let said = [Some(&item.label), item.line.as_ref(), item.detail.as_ref()].into_iter().flatten().map(SharedString::as_ref).collect::<Vec<_>>().join(", ");
        // (As wide as its words, and the room left where there's no detail; beside one, its words
        // stay whole up to 60% of the row and the detail gives way. A roomy row's detail is short: its
        // words take all but that, a third of the row at most.)
        let detailed = item.detail.is_some();
        let end_kept = item.end_kept;
        let words = div()
            .flex_initial()
            .min_w_0()
            .map(|d| if detailed && !roomy { d.flex_shrink_0().max_w(relative(0.6)) } else { d.flex_grow(1.) })
            .child(div().truncate().when_some(item.label_selector, |d, selector| d.debug_selector(move || selector.to_string())).map(|d| if end_kept { d.child(EndKept::new(item.label).size(TypeSize::Small)) } else { d.child(with_found(item.label, found_label, label_color)) }));
        let words = match item.line {
            Some(line) => {
                let selector = item.line_selector;
                let said = div().truncate().text_ui(TypeSize::Caption).text_color(muted_color);
                let said = if end_kept {
                    let mut kept = EndKept::new(line);
                    if let Some(selector) = &selector {
                        kept = kept.first_selector(format!("{selector}-first")).rest_selector(format!("{selector}-rest"));
                    }
                    said.child(kept)
                } else {
                    said.when_some(selector, |d, selector| d.debug_selector(move || selector.to_string())).child(with_found(line, found_line, label_color))
                };
                words.flex().flex_col().child(said)
            }
            None => words,
        };
        let row = div()
            .id(ElementId::Name(item.id))
            .debug_selector(move || selector.to_string())
            .flex()
            .flex_none()
            .w_full()
            .items_center()
            .gap(if roomy { px(10.) } else { space::S2 })
            .map(|d| match (roomy, two_lines) {
                (true, _) => d.min_h(scaled(ROOMY_ROW)).py(space::S1),
                (false, true) => d.min_h(scaled(PICKER_ROW)).py(space::S1),
                (false, false) => d.h(scaled(PICKER_ROW)),
            })
            .when_some(item.spoken, |d, (place, of)| {
                d.role(gpui::Role::ListBoxOption).aria_label(said).aria_selected(on).aria_position_in_set(place).aria_size_of_set(of).when(on, |d| d.aria_active_descendant())
            })
            .px(ROW_SIDE)
            .rounded(radius::NAV)
            .overflow_hidden()
            .text_ui(TypeSize::Small)
            .text_color(label_color)
            .when(on, |d| d.bg(c.hover))
            .when(washes, |d| d.hover(|s| s.bg(c.hover)))
            .when_some(item.on_hover, |d, hover| d.on_hover(move |hovered, window, cx| hover(hovered, window, cx)))
            .when_some(item.on_click, |d, click| d.cursor_pointer().on_click(move |event, window, cx| click(event, window, cx)))
            .children(item.leading.map(|leading| leading(icon_color)))
            .child(words)
            .children(item.detail.map(|detail| {
                let selector = item.detail_selector.clone();
                // (A long detail gives way before the label: it shrinks and is cut short. Up to half
                // the row, or all the label leaves for one whose end is kept: a plan and its login.)
                div().ml_auto().flex_shrink(if roomy { 0. } else { 1. }).min_w_0().when(!end_kept, |d| d.max_w(relative(if roomy { 0.34 } else { 0.5 }))).truncate().when_some(selector, |d, selector| d.debug_selector(move || selector.to_string())).text_ui(TypeSize::Caption).text_color(faint_color).map(|d| if end_kept { d.child(EndKept::new(detail)) } else { d.child(with_found(detail, found_detail, label_color)) })
            }))
            .when(item.checked, |d| {
                let selector = item.checked_selector.clone();
                d.child(div().when_some(selector, |d, selector| d.debug_selector(move || selector.to_string())).flex_none().child(Icon::new(IconName::Check).color(label_color)))
            })
            .children(item.number.map(|n| div().flex_none().w(px(10.)).text_right().text_ui(TypeSize::Caption).text_color(faint_color).child(n.to_string())))
            .children(item.trailing.into_iter().map(|trailing| div().flex_none().flex().items_center().child(trailing)));
        match item.header {
            Some(header) => div().flex().flex_none().w_full().flex_col().child(div().px(ROW_SIDE).pt(if roomy { px(10.) } else { space::S2 }).pb(space::S1).text_ui(TypeSize::Caption).text_color(c.text_faint).child(header)).child(row).into_any_element(),
            None => row.into_any_element(),
        }
    }
}

/// `words` with `found` bold, in the words' full colour. Ranges that aren't in them are left out.
fn with_found(words: SharedString, found: Vec<Range<usize>>, color: gpui::Hsla) -> AnyElement {
    let found: Vec<_> = found
        .into_iter()
        .filter(|range| words.get(range.clone()).is_some_and(|text| !text.is_empty()))
        .map(|range| (range, gpui::HighlightStyle { color: Some(color), font_weight: Some(gpui::FontWeight::SEMIBOLD), ..Default::default() }))
        .collect();
    if found.is_empty() { words.into_any_element() } else { gpui::StyledText::new(words).with_highlights(found).into_any_element() }
}

/// Whether the row at `ix` is highlighted: by the list's own highlight where it has one, else as
/// its owner set it on the row.
fn row_highlighted(list: Option<usize>, ix: usize, own: bool) -> bool {
    list.map_or(own, |at| at == ix)
}

enum Shown {
    Items,
    Empty(SharedString),
    Loading(SharedString),
    Failed(SharedString),
}

/// A search over a list of choices, in a popover's surface (or, [`PickerList::inline`], in a
/// dialog's).
#[derive(IntoElement)]
pub struct PickerList {
    id: SharedString,
    base: Stateful<Div>,
    search: Option<AnyElement>,
    items: Vec<PickerItem>,
    rows: Option<(usize, UniformListScrollHandle, RowAt)>,
    headings: Vec<(usize, SharedString)>,
    under: Vec<PickerItem>,
    highlighted: Option<usize>,
    shown: Shown,
    footer: Vec<AnyElement>,
    foot: Vec<crate::PickerLine>,
    roomy: bool,
    spoken: Option<SharedString>,
    said: Option<AnyElement>,
    max_height: Pixels,
    height: Option<Pixels>,
    scroll: Option<ScrollHandle>,
    inline: bool,
}

impl PickerList {
    /// A picker found by tests as `id` (its list as `{id}-rows`).
    pub fn new(id: impl Into<SharedString>) -> Self {
        let id: SharedString = id.into();
        let selector = id.clone();
        let base = div().id(ElementId::Name(id.clone())).debug_selector(move || selector.to_string()).w(px(264.));
        Self { id, base, search: None, items: Vec::new(), rows: None, headings: Vec::new(), under: Vec::new(), highlighted: None, shown: Shown::Items, footer: Vec::new(), foot: Vec::new(), roomy: false, spoken: None, said: None, max_height: px(308.), height: None, scroll: None, inline: false }
    }

    /// Its search, at its top: a [`crate::SearchField`] in its bare look.
    pub fn search(mut self, search: impl IntoElement) -> Self {
        self.search = Some(search.into_any_element());
        self
    }

    pub fn items(mut self, items: impl IntoIterator<Item = PickerItem>) -> Self {
        self.items.extend(items);
        self
    }

    /// Its choices where there can be hundreds: `count` rows of one height, headings among them
    /// ([`PickerItem::heading`]), each made by `row` only while it's in sight. The owner sets the
    /// highlight on the row itself ([`PickerItem::highlighted`]) and brings one into view with
    /// `scroll`.
    pub fn rows(mut self, count: usize, scroll: &UniformListScrollHandle, row: impl Fn(usize, &mut Window, &mut App) -> PickerItem + 'static) -> Self {
        self.rows = (count > 0).then(|| (count, scroll.clone(), Box::new(row) as RowAt));
        self
    }

    /// Which of its [`PickerList::rows`] are headings, in order, with their words: the one over the
    /// rows in sight stays at the top while they scroll (found by tests as `{id}-heading`).
    pub fn headings(mut self, headings: Vec<(usize, SharedString)>) -> Self {
        self.headings = headings;
        self
    }

    /// Choices that stay in view under the list, however far it scrolls: making a new one, none.
    pub fn under(mut self, items: impl IntoIterator<Item = PickerItem>) -> Self {
        self.under.extend(items);
        self
    }

    /// Which choice the keyboard is on, by its place.
    pub fn highlighted(mut self, at: Option<usize>) -> Self {
        self.highlighted = at;
        self
    }

    /// Nothing to list: the words to say so (what to do about it, where there's something).
    pub fn empty(mut self, words: impl Into<SharedString>) -> Self {
        if self.items.is_empty() && self.rows.is_none() {
            self.shown = Shown::Empty(words.into());
        }
        self
    }

    /// Its choices are still being read.
    pub fn loading(mut self, words: impl Into<SharedString>) -> Self {
        self.shown = Shown::Loading(words.into());
        self
    }

    /// Its choices couldn't be read: why, in the box's words.
    pub fn failed(mut self, why: impl Into<SharedString>) -> Self {
        self.shown = Shown::Failed(why.into());
        self
    }

    /// Under the list: what went wrong picking, a note.
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer.push(footer.into_any_element());
        self
    }

    /// A line at its foot, from edge to edge ([`crate::PickerLine`]): what's still being looked for,
    /// what couldn't be asked.
    pub fn foot(mut self, line: crate::PickerLine) -> Self {
        self.foot.push(line);
        self
    }

    /// Nothing to list, said by an element of its owner's (a title and a line under it).
    pub fn nothing(mut self, said: impl IntoElement) -> Self {
        self.said = Some(said.into_any_element());
        self
    }

    /// The window's one search, over everything: taller rows, room for a face before each, a
    /// card's corners. Give it a [`crate::SearchField::roomy`] search.
    pub fn roomy(mut self) -> Self {
        self.roomy = true;
        self
    }

    /// Said to a screen reader as a list called `name`: each row its words, its line and its detail,
    /// and the highlighted one as where the keyboard is.
    pub fn spoken(mut self, name: impl Into<SharedString>) -> Self {
        self.spoken = Some(name.into());
        self
    }

    /// In a dialog rather than over the page: no surface of its own, as wide as its room, its rows
    /// at the room's edges and its search apart from them. Give it a framed search
    /// (a [`crate::SearchField`] on a field made `in_frame`).
    pub fn inline(mut self) -> Self {
        self.inline = true;
        self.base = self.base.w_full();
        self
    }

    /// The tallest its list grows before it scrolls.
    pub fn max_height(mut self, height: Pixels) -> Self {
        self.max_height = height;
        self
    }

    /// Its list is this tall whatever it holds, so nothing under it moves as typing narrows it.
    pub fn height(mut self, height: Pixels) -> Self {
        self.height = Some(height);
        self
    }

    /// Where its list is scrolled, so the owner can keep the highlighted choice in view and the
    /// list can fade its last rows while there's more below.
    pub fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.scroll = Some(handle.clone());
        self
    }
}

impl Styled for PickerList {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for PickerList {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for PickerList {}

impl RenderOnce for PickerList {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let id = self.id;
        // (As it was last drawn: how far it scrolls, and how far it has.)
        let scrolled = self.rows.as_ref().map(|(_, scroll, _)| scroll.0.borrow().base_handle.clone()).or_else(|| self.scroll.clone());
        let more_below = scrolled.is_some_and(|scroll| scroll.max_offset().y + scroll.offset().y > px(1.));
        let highlighted = self.highlighted;
        let (roomy, spoken) = (self.roomy, self.spoken);
        let choices = self.items.iter().filter(|item| !item.quiet).count();
        let mut place = 0;
        let rows: Vec<AnyElement> = self.items.into_iter().enumerate().map(|(ix, mut item)| {
            item.highlighted = row_highlighted(highlighted, ix, item.highlighted);
            item.roomy = roomy;
            place += usize::from(!item.quiet);
            item.spoken = (spoken.is_some() && !item.quiet).then_some((place, choices));
            item.into_any_element()
        }).collect();
        let state: Option<AnyElement> = match self.shown {
            Shown::Items => None,
            Shown::Empty(words) => Some(Empty::new(SharedString::from(format!("{id}-empty")), words).dense().into_any_element()),
            Shown::Loading(words) => Some(div().px(ROW_SIDE).py(space::S2).child(LoadingLabel::new(SharedString::from(format!("{id}-loading")), words).compact()).into_any_element()),
            Shown::Failed(why) => Some(CouldntLoad::new(SharedString::from(format!("{id}-failed")), why).dense().into_any_element()),
        };
        let list_id = SharedString::from(format!("{id}-rows"));
        let inline = self.inline;
        let foot_below = !self.under.is_empty() || !self.foot.is_empty();
        let under = (!self.under.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .flex_none()
                .child(crate::Divider::horizontal().mx(if inline { px(0.) } else { crate::popover::content_side() }))
                .child(div().flex().flex_col().when(!inline, |d| d.p(CARD_INSET)).children(self.under.into_iter().map(|mut item| {
                    item.roomy = roomy;
                    item
                })))
        });
        let list = match self.rows {
            Some((count, scroll, row)) => {
                let selector = list_id.clone();
                let said = ElementId::Name(SharedString::from(format!("{id}-list")));
                let list = uniform_list(ElementId::Name(list_id), count, move |range, window, cx| {
                    range
                        .map(|ix| {
                            let mut item = row(ix, window, cx);
                            item.roomy = roomy;
                            item.into_any_element()
                        })
                        .collect()
                })
                .with_sizing_behavior(ListSizingBehavior::Infer)
                .with_decoration(HeadingKept { headings: self.headings, id: SharedString::from(format!("{id}-heading")) })
                .track_scroll(&scroll)
                .debug_selector(move || selector.to_string())
                .w_full()
                .max_h(self.max_height)
                .when_some(self.height, |d, height| d.h(height))
                .when(!inline, |d| d.p(CARD_INSET));
                div().id(said).when_some(spoken, |d, name| d.role(gpui::Role::ListBox).aria_label(name)).child(list).into_any_element()
            }
            None => div()
                .id(ElementId::Name(list_id.clone()))
                .debug_selector(move || list_id.to_string())
                .when_some(spoken, |d, name| d.role(gpui::Role::ListBox).aria_label(name))
                .when_some(self.scroll, |d, scroll| d.track_scroll(&scroll))
                .max_h(self.max_height)
                .when_some(self.height, |d, height| d.h(height))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .when(!inline, |d| if roomy { d.px(space::S2).pt(space::S1).pb(space::S2) } else { d.p(CARD_INSET) })
                .children(rows)
                .children(state)
                .children(self.said)
                .into_any_element(),
        };
        self.base
            .flex()
            .flex_col()
            .when(!inline, |d| d.occlude().popover_shell(cx))
            .when(roomy, |d| d.rounded(radius::CARD).overflow_hidden())
            .when(inline, |d| d.gap(space::S2))
            .children(self.search)
            .child(
                div()
                    .relative()
                    .child(list)
                    // More rows than fit: the last ones fade, so it's seen that it scrolls.
                    .when(more_below, |d| {
                        let selector = format!("{id}-more");
                        let fade = crate::marks::ScrollFade::bottom(c.elevated).size(px(28.)).selector(selector);
                        d.child(if inline || foot_below { fade } else { fade.corners(radius::POPOVER) })
                    }),
            )
            .children(under)
            .children(self.foot)
            .children(self.footer.into_iter().map(|footer| div().when(!inline, |d| d.px(crate::popover::content_side()).pb(CARD_INSET)).child(footer)))
    }
}

#[cfg(test)]
mod tests {
    use super::row_highlighted;

    #[test]
    fn a_row_keeps_its_own_highlight_when_the_list_has_none() {
        assert!(row_highlighted(None, 2, true), "the owner's highlight on a row stays");
        assert!(!row_highlighted(None, 2, false));
        assert!(row_highlighted(Some(2), 2, false), "the list's highlight is shown");
        assert!(!row_highlighted(Some(1), 2, true), "the list's highlight is the only one");
    }
}
