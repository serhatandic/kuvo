//! A dropdown's trigger: what's chosen, with the chevron that says a menu opens from it. Hand it to
//! [`crate::menu::PopoverMenu`] as its trigger; the menu is the popover's.
//!
//! Three looks, by where it sits:
//!
//! - [`DropdownStyle::Field`]: a setting's value in a form or a Settings row, framed like a text
//!   field, with the up-and-down chevrons of a choice of one;
//! - [`DropdownStyle::Chip`]: a small framed choice in a row of others (a bot's model, the computer
//!   something goes on);
//! - [`DropdownStyle::Quiet`]: words in a sentence or a bar that open a menu (which computer, how
//!   long), framed only while pointed at or open.
//!
//! Its states: as it is, pointed at, open (`open`), off (`disabled`: quiet, and it doesn't take the
//! pointer; don't wrap it in a menu then), and nothing chosen yet (a dash).
//!
//! (A trigger alone rather than a trigger with its menu: Kuvo's menus are built as they open, from
//! the box's choices at that moment, so the menu stays the caller's.)

use gpui::{
    AnyElement, App, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    icon::{Icon, IconName, IconSize},
    menu::Tooltip,
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

/// Where a dropdown sits, and so how it looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DropdownStyle {
    /// A setting's value, framed like a text field (32 px).
    #[default]
    Field,
    /// A small framed choice among others (28 px).
    Chip,
    /// Words that open a menu, framed only while pointed at or open.
    Quiet,
}

impl DropdownStyle {
    /// Its height; the quiet one takes the line it's in.
    pub fn height(self) -> Option<Pixels> {
        match self {
            DropdownStyle::Field => Some(px(32.)),
            DropdownStyle::Chip => Some(px(28.)),
            DropdownStyle::Quiet => None,
        }
    }
}

#[derive(IntoElement)]
pub struct Dropdown {
    id: ElementId,
    selector: Option<SharedString>,
    value: SharedString,
    style: DropdownStyle,
    leading: Option<AnyElement>,
    detail: Option<SharedString>,
    min_width: Option<Pixels>,
    max_width: Option<Pixels>,
    full_width: bool,
    disabled: bool,
    open: bool,
    muted: bool,
    tint: Option<(Hsla, Hsla)>,
    text: Option<TypeSize>,
    tooltip: Option<SharedString>,
    value_selector: Option<SharedString>,
    tab_stop: bool,
}

impl Dropdown {
    /// A dropdown showing `value` (a dash when it's empty: nothing chosen yet). Its debug selector
    /// is its id unless [`Dropdown::selector`] says otherwise.
    pub fn new(id: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        let id: SharedString = id.into();
        Self {
            selector: Some(id.clone()),
            id: id.into(),
            value: value.into(),
            style: DropdownStyle::Field,
            leading: None,
            detail: None,
            min_width: None,
            max_width: None,
            full_width: false,
            disabled: false,
            open: false,
            muted: false,
            tint: None,
            text: None,
            tooltip: None,
            value_selector: None,
            tab_stop: false,
        }
    }

    pub fn style(mut self, style: DropdownStyle) -> Self {
        self.style = style;
        self
    }

    pub fn chip(self) -> Self {
        self.style(DropdownStyle::Chip)
    }

    pub fn quiet(self) -> Self {
        self.style(DropdownStyle::Quiet)
    }

    /// The debug selector tests find it by, when it isn't its id.
    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// Before the value: a swatch, a service's mark, an icon.
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    /// After the value, quieter: what's beside it (a model's account, a count).
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn min_width(mut self, width: Pixels) -> Self {
        self.min_width = Some(width);
        self
    }

    pub fn max_width(mut self, width: Pixels) -> Self {
        self.max_width = Some(width);
        self
    }

    /// Takes its parent's width.
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Off: drawn quiet, and it takes no pointer. Don't open a menu from it.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Its menu is open: drawn as pointed at.
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// What's shown is the default, not a choice: its words quieter.
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// Its words and chevron in a tone of their own (a limit that's near: the warning's).
    pub fn tint(mut self, text: Hsla, chevron: Hsla) -> Self {
        self.tint = Some((text, chevron));
        self
    }

    /// Its words' size, when the place it's in sets one (a quiet one takes its line's otherwise).
    pub fn text_size(mut self, size: TypeSize) -> Self {
        self.text = Some(size);
        self
    }

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// The debug selector of its value's words, for a test that reads what's shown.
    pub fn value_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.value_selector = Some(selector.into());
        self
    }

    /// A stop for Tab, its edge in the accent while it has the keyboard.
    pub fn tab_stop(mut self) -> Self {
        self.tab_stop = true;
        self
    }
}

impl RenderOnce for Dropdown {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let style = self.style;
        let off = self.disabled;
        let (text_color, chevron_color) = self.tint.unwrap_or(match (style, off, self.muted) {
            (_, true, _) => (c.text_muted, c.text_faint),
            (_, false, true) => (c.text_muted, c.text_faint),
            (DropdownStyle::Field, false, false) => (c.text, c.icon),
            (DropdownStyle::Chip, false, false) => (c.text, c.text_faint),
            (DropdownStyle::Quiet, false, false) => (c.text, c.text_muted),
        });
        let value = if self.value.is_empty() { SharedString::from("—") } else { self.value };
        let size = self.text.or(match style {
            DropdownStyle::Field => Some(TypeSize::Body),
            DropdownStyle::Chip => Some(TypeSize::Small),
            DropdownStyle::Quiet => None,
        });
        // (The field's two chevrons say "a choice of one", as a select does; the chip's and the
        // quiet one's single chevron says "opens a menu" where there's less room.)
        let chevron: AnyElement = match style {
            DropdownStyle::Field => div()
                .flex()
                .flex_none()
                .flex_col()
                .child(Icon::new(IconName::ChevronUp).size(IconSize::Indicator).color(chevron_color))
                .child(Icon::new(IconName::ChevronDown).size(IconSize::Indicator).color(chevron_color))
                .into_any_element(),
            DropdownStyle::Chip | DropdownStyle::Quiet => {
                div().flex_none().child(Icon::new(IconName::ChevronDown).size(IconSize::XSmall).color(chevron_color)).into_any_element()
            }
        };
        let selector = self.selector;
        div()
            .id(self.id)
            .when_some(selector, |d, selector| d.debug_selector(move || selector.to_string()))
            .flex()
            .flex_none()
            .items_center()
            .min_w_0()
            .when_some(style.height(), |d, h| d.h(h))
            .when_some(self.min_width, |d, w| d.min_w(w))
            .when_some(self.max_width, |d, w| d.max_w(w))
            .when(self.full_width, |d| d.w_full().flex_shrink_1())
            .map(|d| match style {
                DropdownStyle::Field => d
                    .gap(space::S2)
                    .px(space::S3)
                    .rounded(radius::NAV)
                    .border_1()
                    .when(!off, |d| d.border_color(c.border_strong).bg(c.card))
                    // (Off: its frame quiet and no fill, its value as it is.)
                    .when(off, |d| d.border_color(c.border)),
                DropdownStyle::Chip => d
                    .gap(space::S1_5)
                    .px(space::S2)
                    .rounded(radius::NAV)
                    .border_1()
                    .border_color(c.border)
                    .when(!off, |d| d.bg(c.card).hover(|s| s.border_color(c.border_strong)))
                    .when(self.open, |d| d.border_color(c.border_strong)),
                DropdownStyle::Quiet => d
                    .gap(space::S1)
                    .px(space::S1)
                    .rounded(radius::SMALL)
                    .when(!off, |d| d.hover(|s| s.bg(c.hover)))
                    .when(self.open, |d| d.bg(c.hover)),
            })
            .when(!off, |d| d.cursor_pointer())
            .when(self.tab_stop && !off, |d| d.tab_index(0).focus_visible(|s| s.border_color(c.accent)))
            .when_some(self.tooltip, |d, text| d.tooltip(move |_, cx| Tooltip::new(text.clone()).build(cx)))
            .text_color(text_color)
            .when_some(size, |d, size| d.text_ui(size))
            .children(self.leading)
            .child(
                div()
                    .when_some(self.value_selector, |d, selector| d.debug_selector(move || selector.to_string()))
                    .when(style != DropdownStyle::Quiet, |d| d.flex_1())
                    .min_w_0()
                    .truncate()
                    .child(value),
            )
            .children(self.detail.map(|detail| div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(detail)))
            .child(chevron)
    }
}
