//! A segmented control: a few choices side by side in a tinted track, the chosen one raised. For a
//! choice of two to five short words or icons that all fit (Day, Week, Month; Instructions,
//! Files). More, or longer, go in a [`crate::Dropdown`].
//!
//! Its states: chosen (raised, its words full and medium), not chosen (muted, full under the
//! pointer), off (the whole control or one segment: faded, no pointer), and a keyboard focus (the
//! accent ring on the segment that has it).
//!
//! Two sizes: [`SegmentedSize::Default`] (26 px segments, Settings' rows and forms) and
//! [`SegmentedSize::Small`] (24 px, in a panel's or a card's header). Both grow with the text size
//! picked. A page's one big switch (Monthly or Yearly over the plans) is [`Segmented::pill`]: round
//! ends, 30 px segments, the chosen one raised on the card colour.
//!
//! For tests, each segment is found by its id (`{control}-{place}` unless given), and the chosen
//! one's words by `{control}-on-{label}`.
//!
//! (The API follows the usual toggle-button group: segments given in order, each with its own
//! label, icon, tooltip and click. The look is Kuvo's: one track with the chosen segment raised in
//! it, rather than a row of joined outlined buttons, as Settings drew it before there was a piece.)

use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, prelude::FluentBuilder as _, px,
};

use crate::{
    icon::{Icon, IconName, IconSize},
    menu::Tooltip,
    theme::{ActiveTheme, StyledType, TypeSize, radius, scaled, space},
};

type OnClick = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// How tall a segmented control's segments are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SegmentedSize {
    /// 26 px segments in a 30 px track: Settings' rows and forms.
    #[default]
    Default,
    /// 24 px segments in a 28 px track: a panel's or a card's header, a chart's range.
    Small,
}

impl SegmentedSize {
    pub fn segment_height(self) -> Pixels {
        match self {
            SegmentedSize::Default => px(26.),
            SegmentedSize::Small => px(24.),
        }
    }

    fn padding(self) -> Pixels {
        match self {
            SegmentedSize::Default => space::S3,
            SegmentedSize::Small => space::S2,
        }
    }

    fn text(self) -> TypeSize {
        match self {
            SegmentedSize::Default => TypeSize::Small,
            SegmentedSize::Small => TypeSize::Caption,
        }
    }
}

/// One choice in a [`Segmented`].
pub struct Segment {
    id: Option<SharedString>,
    label: Option<SharedString>,
    detail: Option<SharedString>,
    icon: Option<IconName>,
    tooltip: Option<SharedString>,
    trailing: Option<gpui::AnyElement>,
    selected: bool,
    disabled: bool,
    on_click: Option<OnClick>,
}

impl Segment {
    /// A segment with words.
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self { id: None, label: Some(label.into()), detail: None, icon: None, tooltip: None, trailing: None, selected: false, disabled: false, on_click: None }
    }

    /// A segment that's only an icon; `label` is its tooltip.
    pub fn icon_only(icon: IconName, label: impl Into<SharedString>) -> Self {
        Self { id: None, label: None, detail: None, icon: Some(icon), tooltip: Some(label.into()), trailing: None, selected: false, disabled: false, on_click: None }
    }

    /// The id (and debug selector) tests find it by; `{control}-{place}` otherwise.
    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// After its words, fainter: how many there are.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// A mark after its words (a chip saying what it saves: "2 months free").
    pub fn trailing(mut self, element: impl gpui::IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }

    /// An icon before its words.
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// This one can't be chosen now: faded, and it takes no pointer.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// What choosing it does. A chosen segment isn't clicked again.
    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

/// Choices side by side, the chosen one raised.
#[derive(IntoElement)]
pub struct Segmented {
    id: SharedString,
    selector: Option<SharedString>,
    segments: Vec<Segment>,
    size: SegmentedSize,
    full_width: bool,
    wraps: bool,
    disabled: bool,
    pill: bool,
    keeps_focus: bool,
}

impl Segmented {
    /// A control found by tests as `id`.
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self { id: id.into(), selector: None, segments: Vec::new(), size: SegmentedSize::Default, full_width: false, wraps: false, disabled: false, pill: false, keeps_focus: false }
    }

    /// A page's one big switch: round ends, 30 px segments, the chosen one raised on the card
    /// colour (Monthly or Yearly over the plans).
    pub fn pill(mut self) -> Self {
        self.pill = true;
        self
    }

    /// The debug selector tests find it by, when it isn't its id.
    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    pub fn segment(mut self, segment: Segment) -> Self {
        self.segments.push(segment);
        self
    }

    pub fn segments(mut self, segments: impl IntoIterator<Item = Segment>) -> Self {
        self.segments.extend(segments);
        self
    }

    pub fn size(mut self, size: SegmentedSize) -> Self {
        self.size = size;
        self
    }

    pub fn small(self) -> Self {
        self.size(SegmentedSize::Small)
    }

    /// Takes its parent's width, the segments sharing it equally.
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// More choices than fit go on to another line in the same track (a form's longer choice).
    pub fn wraps(mut self) -> Self {
        self.wraps = true;
        self
    }

    /// A press leaves the keyboard where it was, as `Button::keeps_focus`. Tab still reaches it.
    pub fn keeps_focus(mut self) -> Self {
        self.keeps_focus = true;
        self
    }

    /// Nothing in it can be chosen now.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for Segmented {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let size = self.size;
        let all_off = self.disabled;
        let selector = self.selector.unwrap_or_else(|| self.id.clone());
        let control = self.id.clone();
        let pill = self.pill;
        let (height, padding, text) = if pill { (px(30.), space::S4, TypeSize::Small) } else { (scaled(size.segment_height()), size.padding(), size.text()) };
        div()
            .debug_selector(move || selector.to_string())
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S0_5)
            .when(!pill, |d| d.p(px(2.)).rounded(radius::NAV).bg(c.element))
            .when(pill, |d| d.p(px(3.)).rounded(radius::PILL).bg(c.sunken).border_1().border_color(c.border))
            .when(self.full_width, |d| d.w_full())
            .when(self.wraps, |d| d.flex_wrap())
            .children(self.segments.into_iter().enumerate().map(|(ix, segment)| {
                let id = segment.id.unwrap_or_else(|| SharedString::from(format!("{control}-{ix}")));
                let selector = id.clone();
                let off = all_off || segment.disabled;
                let chosen = segment.selected;
                let icon_color = if chosen { c.text } else { c.text_muted };
                // (The chosen one stays focusable: one clicked becomes chosen, and focus dropped with it
                // would leave the window's shortcuts with nowhere to go.)
                let focusable = segment.on_click.is_some() && !off;
                let on_click = segment.on_click.filter(|_| !off && !chosen);
                let named = segment.label.clone().or_else(|| segment.tooltip.clone());
                div()
                    .id(ElementId::Name(id))
                    .debug_selector(move || selector.to_string())
                    .role(gpui::Role::RadioButton)
                    .aria_toggled(chosen.into())
                    .when_some(named, |d, name| d.aria_label(name))
                    .h(height)
                    .when(segment.label.is_some(), |d| d.px(padding))
                    .when(segment.label.is_none(), |d| d.w(height + px(4.)))
                    .when(self.full_width, |d| d.flex_1().min_w_0())
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(if pill { space::S2 } else { space::S1_5 })
                    .rounded(if pill { radius::PILL } else { radius::SMALL })
                    .text_ui(text)
                    .when(chosen, |d| d.bg(if pill { c.card } else { c.element_raised }).text_color(c.text).medium().shadow(theme.card_shadow()))
                    .when(!chosen, |d| d.text_color(c.text_muted))
                    .when(off, |d| d.opacity(0.5))
                    .when(focusable, |d| d.tab_index(0).focus_visible(|s| s.shadow(crate::button::focus_ring(c.focus_ring))))
                    .when(self.keeps_focus, |d| d.on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default()))
                    .when_some(on_click, |d, on_click| {
                        d.cursor_pointer().hover(|s| s.text_color(c.text)).on_click(move |event, window, cx| on_click(event, window, cx))
                    })
                    .when_some(segment.tooltip, |d, text| d.tooltip(move |_, cx| Tooltip::new(text.clone()).build(cx)))
                    .children(segment.icon.map(|icon| Icon::new(icon).size(IconSize::Nav).color(icon_color)))
                    .children(segment.label.map(|label| {
                        let on = chosen.then(|| format!("{control}-on-{label}"));
                        div().when_some(on, |d, on| d.debug_selector(move || on)).min_w_0().truncate().child(label)
                    }))
                    .children(segment.detail.map(|detail| div().flex_none().text_color(c.text_faint).child(detail)))
                    .children(segment.trailing)
            }))
    }
}
