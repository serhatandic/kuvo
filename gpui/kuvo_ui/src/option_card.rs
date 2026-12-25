//! Option cards: one choice of several, each a card with its title, the words under it, and a
//! mark that says it's the one picked (a radio, or a check where more than one can be). For a few
//! choices that need their words to be chosen well (how to remove a computer, which computer leads);
//! a short choice of words goes in a [`crate::Segmented`], a long one in a [`crate::Dropdown`].
//!
//! Two forms:
//!
//! - a card of its own ([`OptionCard::new`]): its edge, its fill, apart from the next;
//! - a row in a list of choices ([`OptionCard::row`] inside [`option_list`]): one card holding them
//!   all, lines between.
//!
//! Two sizes: the title at the body's size, or a size smaller side by side ([`OptionCard::compact`]).
//!
//! A page whose whole point is the choice (the plans) raises its cards ([`OptionCard::raised`]):
//! more room, a card's corners and shadow, the title larger, and the picked one's accent edge
//! thicker with a glow under it, so it reads from across the page.
//!
//! Its states: as it is, pointed at (its edge stronger), picked (the edge and a wash in the accent,
//! or the danger colour for a choice that destroys something: [`OptionCard::danger`]), off
//! (faded, no pointer; say why with [`OptionCard::below`]), and a keyboard focus (the accent
//! edge).
//!
//! (The usual choice card, a radio or a check before a label and a description, with Kuvo's
//! spacing: 12 px inside, the popover's radius, the title at the body size, and a wash of the
//! accent behind the picked one rather than only its edge.)

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    icon::{Icon, IconName, IconSize},
    row::CardCorners as _,
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

/// What marks the picked one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OptionMark {
    /// One of several: a radio before it.
    #[default]
    Radio,
    /// One or more of several: a check before it once picked.
    Check,
    /// Nothing before it; it's picked by its edge and wash alone (a card with a face of its own).
    None,
}

/// One choice.
#[derive(IntoElement)]
pub struct OptionCard {
    id: SharedString,
    title: SharedString,
    description: Option<SharedString>,
    description_lines: usize,
    one_line: bool,
    title_end: Option<AnyElement>,
    leading: Option<AnyElement>,
    below: Vec<AnyElement>,
    mark: OptionMark,
    selected: bool,
    danger: bool,
    disabled: bool,
    compact: bool,
    raised: bool,
    row: Option<bool>,
    first: bool,
    selector: Option<SharedString>,
    on_click: Option<Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
    on_hover: Option<Rc<dyn Fn(&bool, &mut Window, &mut App)>>,
}

impl OptionCard {
    /// A card of its own, found by tests as `id`.
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            description_lines: 0,
            one_line: false,
            title_end: None,
            leading: None,
            below: Vec::new(),
            mark: OptionMark::Radio,
            selected: false,
            danger: false,
            disabled: false,
            compact: false,
            raised: false,
            row: None,
            first: false,
            selector: None,
            on_click: None,
            on_hover: None,
        }
    }

    /// A row in an [`option_list`]; `last` draws no line under it.
    pub fn row(id: impl Into<SharedString>, title: impl Into<SharedString>, last: bool) -> Self {
        let mut card = Self::new(id, title);
        card.row = Some(last);
        card
    }

    /// The first row of its list: its fill takes the list's top corners.
    pub fn first(mut self, first: bool) -> Self {
        self.first = first;
        self
    }

    /// The words under its title, quieter.
    pub fn description(mut self, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        self.description = (!words.is_empty()).then_some(words);
        self
    }

    /// Room for at least this many lines of its words, so cards side by side line up under them
    /// (shown even with no words).
    pub fn description_lines(mut self, lines: usize) -> Self {
        self.description_lines = lines;
        self
    }

    /// Its words on one line, cut where they go on (whole under the pointer): cards that stay one
    /// height whatever they say.
    pub fn one_line(mut self) -> Self {
        self.one_line = true;
        self
    }

    /// At the end of its title's line, quieter (a size, a count).
    pub fn title_end(mut self, end: impl IntoElement) -> Self {
        self.title_end = Some(end.into_any_element());
        self
    }

    /// After its mark, before its words: a face, a service's mark.
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    /// Under its words: why it can't be picked, what picking it comes to.
    pub fn below(mut self, below: impl IntoElement) -> Self {
        self.below.push(below.into_any_element());
        self
    }

    pub fn mark(mut self, mark: OptionMark) -> Self {
        self.mark = mark;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Picking it destroys something: picked, it's in the danger colour.
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// It can't be picked now: faded, and it takes no pointer.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Its words a size smaller, for cards side by side (a grid of suggestions).
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    /// Raised on a page whose whole point is the choice: 20 px inside, a card's corners and
    /// shadow, the title larger and the gap between its parts wider; picked, a 2 px accent edge
    /// with a glow under it.
    pub fn raised(mut self) -> Self {
        self.raised = true;
        self
    }

    /// The debug selector tests find it by, when it isn't its id (one that says it's picked).
    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// Told as the pointer comes onto it and leaves it (a page that previews what's pointed at).
    pub fn on_hover(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }
}

/// The radio a choice is picked by: 16 px, filled with `tint` and a dot once picked.
pub fn radio(selected: bool, tint: Hsla, cx: &App) -> Div {
    let c = &cx.theme().colors;
    div()
        .size(px(16.))
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(if selected { tint } else { c.border_strong })
        .bg(if selected { tint } else { c.surface })
        .flex()
        .items_center()
        .justify_center()
        .when(selected, |d| d.child(div().size(px(6.)).rounded_full().bg(c.text_on_accent)))
}

/// What holds rows of choices ([`OptionCard::row`]): one card, its rows inside.
pub fn option_list(cx: &App) -> Div {
    let c = &cx.theme().colors;
    div().w_full().rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).overflow_hidden().flex().flex_col()
}

impl RenderOnce for OptionCard {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let tint = if self.danger { c.danger } else { c.accent };
        let selected = self.selected;
        let name = self.title.clone();
        let description = self.description.clone();
        let whole = description.clone().filter(|_| self.one_line);
        let clickable = !self.disabled && self.on_click.is_some();
        let selector = self.selector.clone().unwrap_or_else(|| self.id.clone());
        let raised = self.raised && self.row.is_none();
        let mark: Option<AnyElement> = match self.mark {
            OptionMark::Radio => Some(radio(selected, tint, cx).into_any_element()),
            OptionMark::Check => Some(
                div()
                    .size(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |d| d.child(Icon::new(IconName::Check).size(IconSize::Nav).color(if self.danger { c.danger } else { c.accent_text })))
                    .into_any_element(),
            ),
            OptionMark::None => None,
        };
        let words = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(if raised { space::S1_5 } else { space::S0_5 })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            // (Raised, the title between the body's size and a page title's: 18 px.)
                            .map(|d| if raised { d.text_size(crate::theme::scaled(px(18.))).line_height(crate::theme::scaled(px(24.))).font_weight(gpui::FontWeight::SEMIBOLD) } else { d.text_ui(if self.compact { TypeSize::Small } else { TypeSize::Body }).medium() })
                            .text_color(c.text)
                            .child(self.title),
                    )
                    .children(self.title_end.map(|end| div().flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(end))),
            )
            .when(self.description.is_some() || self.description_lines > 0, |d| {
                let size = if self.compact { TypeSize::Caption } else { TypeSize::Small };
                d.child(div().min_h(size.line_height() * self.description_lines as f32).text_ui(size).text_color(c.text_muted).when(self.one_line, |d| d.truncate()).children(self.description))
            })
            .children(self.below.into_iter().map(|below| if raised { div().pt(space::S1_5 + space::S1).child(below).into_any_element() } else { below }));
        let base = div()
            .id(ElementId::Name(self.id))
            .when(self.on_click.is_some(), |row| {
                let role = if self.mark == OptionMark::Check { gpui::Role::CheckBox } else { gpui::Role::RadioButton };
                row.role(role).aria_label(name).aria_toggled(selected.into())
                    .when_some(description, |row, text| row.aria_description(text))
            })
            .debug_selector(move || selector.to_string())
            .when_some(whole, |d, words| d.tooltip(move |_, cx| crate::menu::Tooltip::new(words.clone()).build(cx)))
            .w_full()
            .flex()
            .items_start()
            .gap(space::S3)
            .when(self.disabled, |d| d.opacity(0.6));
        let glow = |color: Hsla| {
            let mut shadows = cx.theme().card_shadow();
            shadows.push(gpui::BoxShadow { color, offset: gpui::point(px(0.), px(10.)), blur_radius: px(32.), spread_radius: px(-6.), inset: false });
            shadows
        };
        let base = match self.row {
            // Raised on a page of choices.
            None if raised => base
                // (The picked one's edge is a pixel wider: its room a pixel less, so nothing moves.)
                .p(if selected { space::S5 - px(1.) } else { space::S5 })
                .rounded(radius::CARD)
                .bg(c.card)
                .border_1()
                .border_color(if selected { tint } else { c.border })
                .when(selected, |d| d.border_2().shadow(glow(tint.opacity(0.30))))
                .when(!selected, |d| d.shadow(cx.theme().card_shadow()))
                .when(clickable && !selected, |d| d.hover(|s| s.border_color(c.border_strong)))
                .when(clickable, |d| d.focus_visible(|s| s.border_color(c.accent))),
            // A card of its own.
            None => base
                .p(space::S3)
                .rounded(radius::POPOVER)
                .border_1()
                .border_color(if selected { tint } else { c.border })
                .bg(if selected { tint.opacity(0.06) } else { c.card })
                .when(clickable && !selected, |d| d.hover(|s| s.border_color(c.border_strong)))
                .when(clickable, |d| d.focus_visible(|s| s.border_color(c.accent))),
            // A row of a list of them.
            Some(last) => base
                .card_corners(self.first, last)
                .px(space::S4)
                .py(space::S3)
                .when(selected, |d| d.bg(tint.opacity(0.08)))
                .when(clickable && !selected, |d| d.hover(|s| s.bg(c.hover)))
                .when(!last, |d| d.relative().child(crate::Divider::row_edge(space::S4).bottom_0()))
                .when(clickable, |d| d.focus_visible(|s| s.bg(c.hover))),
        };
        base.when_some(self.on_click.filter(|_| clickable), |d, on_click| d.cursor_pointer().tab_index(0).on_click(move |event, window, cx| on_click(event, window, cx)))
            .when_some(self.on_hover, |d, on_hover| d.on_hover(move |hovered, window, cx| on_hover(hovered, window, cx)))
            .children(mark.map(|mark| div().pt(px(2.)).flex_none().child(mark)))
            .children(self.leading.map(|leading| div().flex_none().child(leading)))
            .child(words)
    }
}
