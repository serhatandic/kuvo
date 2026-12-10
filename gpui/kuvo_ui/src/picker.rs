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
//! (The usual picker: a query editor over a list whose highlighted row follows the keyboard and
//! the pointer, the delegate's state outside it. Kuvo's owner is the view that opens it, so the
//! picker is an element rather than a view with a delegate; its rows are 30 px, the popover's
//! surface, the highlight the hover wash with its words kept readable on it.)

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, InteractiveElement, Interactivity, IntoElement, ParentElement as _, Pixels,
    RenderOnce, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    group::Empty,
    icon::{Icon, IconName},
    popover::Raised as _,
    small::LoadingLabel,
    state::CouldntLoad,
    theme::{APCA_BODY, APCA_FAINT, ActiveTheme, StyledType, TypeSize, ensure_minimum_contrast, radius, space},
};

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type OnHover = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// The height of a choice's row.
pub const PICKER_ROW: Pixels = px(30.);

/// One choice in a [`PickerList`].
pub struct PickerItem {
    id: SharedString,
    label: SharedString,
    leading: Option<Box<dyn FnOnce(gpui::Hsla) -> AnyElement>>,
    detail: Option<SharedString>,
    header: Option<SharedString>,
    checked: bool,
    checked_selector: Option<SharedString>,
    number: Option<usize>,
    on_click: Option<OnClick>,
    on_hover: Option<OnHover>,
}

impl PickerItem {
    /// A choice found by tests as `id`.
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self { id: id.into(), label: label.into(), leading: None, detail: None, header: None, checked: false, checked_selector: None, number: None, on_click: None, on_hover: None }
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

enum Shown {
    Items,
    Empty(SharedString),
    Loading(SharedString),
    Failed(SharedString),
}

/// A search over a list of choices, in a popover's surface.
#[derive(IntoElement)]
pub struct PickerList {
    id: SharedString,
    base: Stateful<Div>,
    search: Option<AnyElement>,
    items: Vec<PickerItem>,
    highlighted: Option<usize>,
    shown: Shown,
    footer: Vec<AnyElement>,
    max_height: Pixels,
    scroll: Option<ScrollHandle>,
}

impl PickerList {
    /// A picker found by tests as `id` (its list as `{id}-rows`).
    pub fn new(id: impl Into<SharedString>) -> Self {
        let id: SharedString = id.into();
        let selector = id.clone();
        let base = div().id(ElementId::Name(id.clone())).debug_selector(move || selector.to_string()).w(px(264.));
        Self { id, base, search: None, items: Vec::new(), highlighted: None, shown: Shown::Items, footer: Vec::new(), max_height: px(308.), scroll: None }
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

    /// Which choice the keyboard is on, by its place.
    pub fn highlighted(mut self, at: Option<usize>) -> Self {
        self.highlighted = at;
        self
    }

    /// Nothing to list: the words to say so (what to do about it, where there's something).
    pub fn empty(mut self, words: impl Into<SharedString>) -> Self {
        if self.items.is_empty() {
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

    /// The tallest its list grows before it scrolls.
    pub fn max_height(mut self, height: Pixels) -> Self {
        self.max_height = height;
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
        let more_below = self.scroll.as_ref().is_some_and(|scroll| scroll.max_offset().y + scroll.offset().y > px(1.));
        let highlighted = self.highlighted;
        let rows: Vec<AnyElement> = self
            .items
            .into_iter()
            .enumerate()
            .map(|(ix, item)| {
                let on = highlighted == Some(ix);
                // (Its words, marks and detail kept readable on the highlight.)
                let row_bg = on.then(|| c.elevated.blend(c.hover));
                let label_color = row_bg.map_or(c.text, |bg| ensure_minimum_contrast(c.text, bg, APCA_BODY));
                let faint_color = row_bg.map_or(c.text_faint, |bg| ensure_minimum_contrast(c.text_faint, bg, APCA_FAINT));
                let icon_color = row_bg.map_or(c.icon, |bg| ensure_minimum_contrast(c.icon, bg, APCA_FAINT));
                let selector = item.id.clone();
                let row = div()
                    .id(ElementId::Name(item.id))
                    .debug_selector(move || selector.to_string())
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(space::S2)
                    .h(PICKER_ROW)
                    .px(space::S2)
                    .rounded(radius::NAV)
                    .text_ui(TypeSize::Small)
                    .text_color(label_color)
                    .when(on, |d| d.bg(c.hover))
                    .when_some(item.on_hover, |d, hover| d.on_hover(move |hovered, window, cx| hover(hovered, window, cx)))
                    .when_some(item.on_click, |d, click| d.cursor_pointer().on_click(move |event, window, cx| click(event, window, cx)))
                    .children(item.leading.map(|leading| leading(icon_color)))
                    .child(div().flex_1().min_w_0().truncate().child(item.label))
                    .children(item.detail.map(|detail| div().flex_none().text_ui(TypeSize::Caption).text_color(faint_color).child(detail)))
                    .when(item.checked, |d| {
                        let selector = item.checked_selector.clone();
                        d.child(div().when_some(selector, |d, selector| d.debug_selector(move || selector.to_string())).flex_none().child(Icon::new(IconName::Check).color(label_color)))
                    })
                    .children(item.number.map(|n| div().flex_none().w(px(10.)).text_right().text_ui(TypeSize::Caption).text_color(faint_color).child(n.to_string())));
                match item.header {
                    Some(header) => div().flex().flex_none().flex_col().child(div().px(space::S2).pt(space::S2).pb(space::S1).text_ui(TypeSize::Caption).text_color(c.text_faint).child(header)).child(row).into_any_element(),
                    None => row.into_any_element(),
                }
            })
            .collect();
        let state: Option<AnyElement> = match self.shown {
            Shown::Items => None,
            Shown::Empty(words) => Some(Empty::new(SharedString::from(format!("{id}-empty")), words).dense().into_any_element()),
            Shown::Loading(words) => Some(div().p(space::S2).child(LoadingLabel::new(SharedString::from(format!("{id}-loading")), words).compact()).into_any_element()),
            Shown::Failed(why) => Some(CouldntLoad::new(SharedString::from(format!("{id}-failed")), why).dense().into_any_element()),
        };
        let list_id = SharedString::from(format!("{id}-rows"));
        self.base
            .occlude()
            .flex()
            .flex_col()
            .popover_surface(cx)
            .children(self.search)
            .child(
                div()
                    .relative()
                    .child(
                        div()
                            .id(ElementId::Name(list_id.clone()))
                            .debug_selector(move || list_id.to_string())
                            .when_some(self.scroll, |d, scroll| d.track_scroll(&scroll))
                            .max_h(self.max_height)
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .p(space::S1)
                            .children(rows)
                            .children(state),
                    )
                    // More rows than fit: the last ones fade, so it's seen that it scrolls.
                    .when(more_below, |d| {
                        let selector = format!("{id}-more");
                        d.child(
                            div()
                                .debug_selector(move || selector)
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(28.))
                                .rounded_b(radius::POPOVER)
                                .bg(gpui::linear_gradient(180., gpui::linear_color_stop(c.elevated.opacity(0.), 0.), gpui::linear_color_stop(c.elevated, 1.))),
                        )
                    }),
            )
            .children(self.footer.into_iter().map(|footer| div().px(space::S3).pb(space::S1).child(footer)))
    }
}
