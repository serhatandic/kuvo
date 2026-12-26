//! Small pieces: a switch, a checkbox, chips, count badges and a spinner. (Status dots and
//! avatars are in [`crate::marks`], and said here too.)
//!
//! Switches and checkboxes hold no state: the view that draws them owns the value and changes
//! it in `on_change`, so what's shown is always what the box says.

use std::{rc::Rc, time::Duration};

use gpui::{
    App, ClickEvent, ElementId, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder as _, px, svg,
};

use crate::{
    icon::{Icon, IconName, IconSize},
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

pub use crate::marks::{Avatar, StatusDot, status_dot};

type ChangeHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type RemoveHandler = Rc<dyn Fn(&mut Window, &mut App)>;

/// A switch, for settings that take effect at once.
#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    on: bool,
    disabled: bool,
    label: Option<SharedString>,
    on_change: Option<ChangeHandler>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, on: bool) -> Self {
        Self { id: id.into(), on, disabled: false, label: None, on_change: None }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called with the new value when the switch is clicked, or pressed with Space or Return.
    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        // The thumb stays white either way, as on macOS; only the track says on or off.
        let (track, thumb) = if self.on { (c.accent, c.text_on_accent) } else { (c.border_strong, c.text_on_accent) };
        let ring = c.focus_ring;
        let on = self.on;
        let selector = self.id.to_string();
        let mut root = div()
            .debug_selector(move || selector)
            .id(self.id)
            .flex()
            .items_center()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_none()
                    .w(px(30.))
                    .h(px(18.))
                    .p(px(2.))
                    .rounded(radius::PILL)
                    .bg(track)
                    .when(on, |d| d.justify_end())
                    .child(div().size(px(14.)).rounded(radius::PILL).bg(thumb).shadow(cx.theme().card_shadow())),
            )
            .children(self.label);
        if self.disabled {
            root = root.opacity(0.4);
        } else {
            root = root
                .cursor_pointer()
                .tab_index(0)
                .rounded(radius::PILL)
                .focus_visible(move |s| s.shadow(crate::button::focus_ring(ring)));
            if let Some(handler) = self.on_change {
                root = root.on_click(move |_, window, cx| handler(!on, window, cx));
            }
        }
        root
    }
}

/// A checkbox, for choices that are confirmed later (a form, a list of things to include).
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    checked: bool,
    disabled: bool,
    label: Option<SharedString>,
    on_change: Option<ChangeHandler>,
}

impl Checkbox {
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self { id: id.into(), checked, disabled: false, label: None, on_change: None }
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

/// A checkbox's group: its box answers a pointer anywhere on it.
const CHECKBOX: &str = "checkbox";

impl RenderOnce for Checkbox {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let checked = self.checked;
        let disabled = self.disabled;
        let ring = c.focus_ring;
        let selector = self.id.to_string();
        // Disabled reads as such at a glance, in light and dark: a filled, sunken box with a soft
        // edge (no empty well to click) and a faint label.
        // The box answers the pointer, also from its label: words that change colour read as a link.
        let box_ = div()
            .id("box")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded(radius::SMALL)
            .map(|d| match (checked, disabled) {
                (true, false) => d
                    .bg(c.accent)
                    .group_hover(CHECKBOX, |s| s.bg(c.accent_hover))
                    .group_active(CHECKBOX, |s| s.bg(c.accent_pressed))
                    .child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.text_on_accent)),
                (true, true) => d.bg(c.sunken).border_1().border_color(c.border).child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.text_faint)),
                (false, true) => d.bg(c.sunken).border_1().border_color(c.border),
                (false, false) => d
                    .bg(c.surface)
                    .border_1()
                    .border_color(c.border_strong)
                    .group_hover(CHECKBOX, |s| s.border_color(c.text_faint))
                    .group_active(CHECKBOX, |s| s.bg(c.element).border_color(c.text_muted)),
            })
            .when(disabled, |d| {
                let selector = format!("{selector}-disabled");
                d.debug_selector(move || selector)
            });
        let label = self.label.map(|label| {
            let selector = format!("{selector}-label");
            div().debug_selector(move || selector).when(disabled, |d| d.text_color(c.text_faint)).child(label)
        });
        let mut root = div()
            .debug_selector(move || selector)
            .id(self.id)
            .group(CHECKBOX)
            .flex()
            .items_center()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(box_)
            .children(label);
        if disabled {
            root = root.cursor_not_allowed();
        } else {
            root = root
                .cursor_pointer()
                .tab_index(0)
                .rounded(radius::SMALL)
                .focus_visible(move |s| s.shadow(crate::button::focus_ring(ring)));
            if let Some(handler) = self.on_change {
                root = root.on_click(move |_, window, cx| handler(!checked, window, cx));
            }
        }
        root
    }
}

/// How a chip reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChipTone {
    #[default]
    Neutral,
    Success,
    Warning,
    Danger,
    Accent,
}

/// A chip: a short tag (a filter, a status, a label, a file in the composer's context).
///
/// Two shapes: a tag with small corners (the default), and a [`Self::pill`] for a mark that sits
/// among a row's words (a label, a version, a count of sub-items). Both are 22 px high, or 18 px
/// [`Self::small`] beside small words. A tone colours a mark that means something; a neutral one
/// stays quiet. It can be clicked ([`Self::on_click`]) where it opens what it names.
#[derive(IntoElement)]
pub struct Chip {
    id: ElementId,
    label: SharedString,
    icon: Option<IconName>,
    leading: Option<gpui::AnyElement>,
    dot: bool,
    tone: ChipTone,
    selected: bool,
    pill: bool,
    small: bool,
    quiet: bool,
    strong: bool,
    solid: bool,
    max_w: Option<Pixels>,
    shrinks: bool,
    tooltip: Option<SharedString>,
    on_click: Option<ClickHandler>,
    on_remove: Option<RemoveHandler>,
}

impl Chip {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            leading: None,
            dot: false,
            tone: ChipTone::Neutral,
            selected: false,
            pill: false,
            small: false,
            quiet: false,
            strong: false,
            solid: false,
            max_w: None,
            shrinks: false,
            tooltip: None,
            on_click: None,
            on_remove: None,
        }
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// A mark of the screen's before the label, in the icon's place (a label's own colour dot, a
    /// small meter, a face).
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    /// A status dot before the label, in the chip's tone ("● Detected").
    pub fn dot(mut self) -> Self {
        self.dot = true;
        self
    }

    pub fn tone(mut self, tone: ChipTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Round ends, for a mark among a row's words.
    pub fn pill(mut self) -> Self {
        self.pill = true;
        self
    }

    /// 18 px high, beside small words (a message's author, a plan's name).
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// A neutral chip's words in the muted colour: a fact beside a name rather than a tag.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Its words a little heavier, where it names something (a version, a saving).
    pub fn strong(mut self) -> Self {
        self.strong = true;
        self
    }

    /// Filled with its tone, its words on it: the one mark among a few that stands out (a plan
    /// that's recommended). Neutral, it's filled with the primary colour.
    pub fn solid(mut self) -> Self {
        self.solid = true;
        self
    }

    /// The widest it gets; its label truncates past it.
    pub fn max_w(mut self, max_w: Pixels) -> Self {
        self.max_w = Some(max_w);
        self
    }

    /// It gives way where there's too little room for it and the title beside it, its label
    /// truncated ([`crate::ListRow::title_extra_shrinks`]).
    pub fn shrinks(mut self) -> Self {
        self.shrinks = true;
        self
    }

    /// Words shown when the pointer rests on it.
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// What a click does: it opens what it names (a hover shows it can be clicked).
    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// Shows a small × that removes the chip.
    pub fn on_remove(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_remove = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Chip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let tone = match self.tone {
            ChipTone::Neutral => (c.text_muted, c.text_muted),
            ChipTone::Success => (c.success, c.success),
            ChipTone::Warning => (c.warning, c.warning_text),
            ChipTone::Danger => (c.danger, c.danger),
            ChipTone::Accent => (c.accent, c.accent_text),
        };
        // (The wash and edge are the tone's mark colour; its words, the tone's colour for words.)
        let (bg, border, text) = if self.solid {
            match self.tone {
                ChipTone::Neutral => (c.primary, c.primary, c.text_on_primary),
                _ => (tone.0, tone.0, c.text_on_accent),
            }
        } else if self.selected {
            (c.accent.opacity(0.12), c.accent.opacity(0.35), c.accent_text)
        } else if self.tone == ChipTone::Neutral {
            (c.element, c.border, if self.quiet { c.text_muted } else { c.text })
        } else {
            (tone.0.opacity(0.10), tone.0.opacity(0.25), tone.1)
        };
        let hover = c.pressed;
        let row_hover = c.hover;
        let selector = self.id.to_string();
        let remove_selector = format!("{selector}-remove");
        let tooltip = self.tooltip;
        div()
            .debug_selector(move || selector)
            .id(self.id)
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S1)
            .h(crate::theme::scaled(px(if self.small { 18. } else { 22. })))
            .px(if self.small { space::S1_5 } else { space::S2 })
            .rounded(if self.pill { radius::PILL } else { radius::SMALL })
            .bg(bg)
            .border_1()
            .border_color(border)
            .text_ui(TypeSize::Caption)
            .text_color(text)
            .when(self.strong, |d| d.medium())
            .when_some(self.max_w, |d, max_w| d.max_w(max_w).min_w_0())
            .when(self.shrinks, |d| d.flex_shrink_1().min_w_0())
            .when(self.dot, |d| d.child(StatusDot::new(tone.0)))
            .children(self.icon.map(|i| Icon::new(i).size(IconSize::Nav).color(text)))
            .children(self.leading)
            .child(div().min_w_0().truncate().child(self.label))
            .when_some(tooltip, |d, tip| d.tooltip(move |_, cx| crate::menu::Tooltip::new(tip.clone()).build(cx)))
            .when_some(self.on_click, |d, click| {
                d.cursor_pointer().hover(move |s| s.bg(row_hover)).on_click(move |event, window, cx| click(event, window, cx))
            })
            .children(self.on_remove.map(|remove| {
                div()
                    .debug_selector(move || remove_selector)
                    .id("remove")
                    .ml(px(-2.))
                    .mr(px(-4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(move |_, window, cx| remove(window, cx))
                    .tooltip(|_, cx| crate::menu::Tooltip::new("Remove").build(cx))
                    .child(Icon::new(IconName::Close).size(IconSize::Nav).color(text))
            }))
    }
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// What's quoted in a message being written, above its field: a quote mark, the words on one line
/// (their runs of spaces closed up, in curly quotes), "With reply" where a reply goes with them, and
/// × to take it off. Its selectors: the id, `un{id}` on ×, `{name}-with-reply-{at}` on the chip.
#[derive(IntoElement)]
pub struct QuoteChip {
    name: &'static str,
    at: usize,
    words: SharedString,
    with_reply: bool,
    on_remove: Option<ClickHandler>,
}

impl QuoteChip {
    /// The `at`th quote of a list called `name` (its selector is `{name}-{at}`).
    pub fn new(name: &'static str, at: usize, text: &str) -> Self {
        let words = format!("“{}”", text.split_whitespace().collect::<Vec<_>>().join(" ")).into();
        Self { name, at, words, with_reply: false, on_remove: None }
    }

    /// Says a reply goes with the quote.
    pub fn with_reply(mut self, with_reply: bool) -> Self {
        self.with_reply = with_reply;
        self
    }

    pub fn on_remove(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_remove = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for QuoteChip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let Self { name, at, words, with_reply, on_remove } = self;
        div()
            .id((name, at))
            .debug_selector(move || format!("{name}-{at}"))
            .flex()
            .items_center()
            .gap(space::S2)
            .h(px(32.))
            .pl(space::S2)
            .pr(space::S1)
            .rounded(radius::NAV)
            .bg(c.sunken)
            .child(Icon::new(IconName::Quote).size(IconSize::Nav).color(c.text_faint))
            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(words))
            .when(with_reply, |d| d.child(Chip::new(SharedString::from(format!("{name}-with-reply-{at}")), "With reply").small().quiet()))
            .children(on_remove.map(|remove| {
                div().debug_selector(move || format!("un{name}-{at}")).child(
                    crate::Button::icon_only(("un-quote", at), IconName::Close, "Remove Quote")
                        .ghost()
                        .size(crate::ButtonSize::Small)
                        .on_click(move |event, window, cx| remove(event, window, cx)),
                )
            }))
    }
}


/// A filter over a list, as a pill: its name, the box's count of what it lets through where one is
/// said, filled while it's on. A row of them narrows a list (the Marketplace's categories, the Work
/// Queue's statuses). Its selectors: the id, `{id}-on` while on, and `{id}-count-{n}`.
#[derive(IntoElement)]
pub struct FilterChip {
    id: SharedString,
    label: SharedString,
    count: Option<usize>,
    on: bool,
    quiet: bool,
    on_click: Option<ClickHandler>,
}

impl FilterChip {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self { id: id.into(), label: label.into(), count: None, on: false, quiet: false, on_click: None }
    }

    pub fn count(mut self, count: Option<usize>) -> Self {
        self.count = count;
        self
    }

    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }

    /// Drawn fainter while off: a filter that lets nothing through now.
    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for FilterChip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (on, quiet) = (self.on, self.quiet && !self.on);
        let selector = self.id.to_string();
        let on_selector = format!("{selector}-on");
        let count_selector = self.count.map(|count| format!("{selector}-count-{count}"));
        let (hover, hover_text) = (c.hover, c.text);
        div()
            .id(ElementId::Name(self.id))
            .debug_selector(move || selector)
            .flex_none()
            .h(px(28.))
            .px(space::S3)
            .rounded(radius::PILL)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(space::S1_5)
            .text_ui(TypeSize::Caption)
            .when(on, |d| d.bg(c.primary).medium().text_color(c.text_on_primary))
            .when(!on, |d| {
                d.bg(c.element).border_1().border_color(c.border).text_color(if quiet { c.text_faint } else { c.text_muted }).hover(move |s| s.bg(hover).text_color(hover_text))
            })
            .child(div().when(on, |d| d.debug_selector(move || on_selector)).child(self.label))
            .children(self.count.zip(count_selector).map(|(count, selector)| {
                div().debug_selector(move || selector).text_color(if on { c.text_on_primary.opacity(0.7) } else { c.text_faint }).child(count.to_string())
            }))
            .when_some(self.on_click, |d, click| d.on_click(move |event, window, cx| click(event, window, cx)))
    }
}

/// A count in a pill: unread messages, sessions waiting for you. Shows "99+" past 99.
pub fn count_badge(count: usize, cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let text = if count > 99 { "99+".to_string() } else { count.to_string() };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .min_w(crate::theme::scaled(px(16.)))
        .h(crate::theme::scaled(px(16.)))
        .px(px(4.))
        .rounded(radius::PILL)
        .bg(c.accent)
        .text_ui(TypeSize::Caption)
        .medium()
        .text_color(c.text_on_accent)
        .child(text)
}

/// A line of status where only what waits on you is coloured: `words` in the caller's colour (the
/// second level), and the part `attention` names ("1 waiting on you", a byte range of `words`) in
/// the theme's calmer attention colour. "1 at work" stays as quiet as the rest.
pub fn status_words(words: impl Into<SharedString>, attention: Option<std::ops::Range<usize>>, cx: &App) -> gpui::StyledText {
    let words: SharedString = words.into();
    let color = cx.theme().colors.warning_text;
    let highlights = attention.filter(|range| range.end <= words.len() && words.is_char_boundary(range.start) && words.is_char_boundary(range.end)).map(|range| (range, gpui::HighlightStyle { color: Some(color), ..Default::default() }));
    gpui::StyledText::new(words).with_highlights(highlights)
}

/// Something to do at the end of a line of words, as words of that line ("It was London. Undo"): the
/// line's own size, in the link colour, underlined under the pointer and the keyboard.
pub fn words_action(id: impl Into<SharedString>, label: impl Into<SharedString>, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> impl IntoElement {
    let (id, label): (SharedString, SharedString) = (id.into(), label.into());
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector)
        .flex_none()
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .cursor_pointer()
        .text_color(cx.theme().colors.accent_text)
        .hover(|s| s.underline())
        .focus_visible(|s| s.underline())
        .child(label)
        .on_click(on_click)
}

/// A ring of `share` (0 to 1): a faint track, and an arc from the top, clockwise, `size` across,
/// its line `stroke` wide (an account's use, a conversation's context). Absolute, at its parent's
/// top left: put it in a box of `size`.
pub fn ring(size: Pixels, stroke: Pixels, share: f32, color: Hsla, track: Hsla) -> impl IntoElement {
    use gpui::{LineCap, PathBuilder, PathStyle, StrokeOptions, canvas, point};
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let r = (size - stroke) / 2.;
            let center = point(bounds.origin.x + size / 2., bounds.origin.y + size / 2.);
            let style = || PathStyle::Stroke(StrokeOptions { line_width: f32::from(stroke), line_cap: LineCap::Round, ..Default::default() });
            let top = point(center.x, center.y - r);
            let bottom = point(center.x, center.y + r);
            let mut full = PathBuilder::stroke(stroke).with_style(style());
            full.move_to(top);
            full.arc_to(point(r, r), px(0.), false, true, bottom);
            full.arc_to(point(r, r), px(0.), false, true, top);
            if let Ok(path) = full.build() {
                window.paint_path(path, track);
            }
            let share = share.clamp(0., 1.);
            if share <= 0.005 {
                return;
            }
            let mut arc = PathBuilder::stroke(stroke).with_style(style());
            arc.move_to(top);
            if share >= 0.995 {
                arc.arc_to(point(r, r), px(0.), false, true, bottom);
                arc.arc_to(point(r, r), px(0.), false, true, top);
            } else {
                let angle = share * std::f32::consts::TAU;
                let end = point(center.x + r * angle.sin(), center.y - r * angle.cos());
                arc.arc_to(point(r, r), px(0.), share > 0.5, true, end);
            }
            if let Ok(path) = arc.build() {
                window.paint_path(path, color);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size(size)
}

/// A checklist item's mark (Chief's getting-started checklist): a dashed circle for one still to
/// do, and a filled circle with a check for one done (`color` fills it, `on` draws the check). One
/// under way is a [`spinner`]. `size` across; it holds its place in a row.
pub fn check_mark(done: bool, size: Pixels, color: Hsla, on: Hsla) -> impl IntoElement {
    use gpui::{LineCap, PathBuilder, PathStyle, StrokeOptions, canvas, point};
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let stroke = px(1.2);
            let r = (size - stroke) / 2. - px(0.5);
            let center = point(bounds.origin.x + size / 2., bounds.origin.y + size / 2.);
            let at = |angle: f32| point(center.x + r * angle.sin(), center.y - r * angle.cos());
            if done {
                let mut disc = PathBuilder::fill();
                disc.move_to(at(0.));
                disc.arc_to(point(r, r), px(0.), false, true, at(std::f32::consts::PI));
                disc.arc_to(point(r, r), px(0.), false, true, at(0.));
                disc.close();
                if let Ok(path) = disc.build() {
                    window.paint_path(path, color);
                }
                let unit = f32::from(size) / 16.;
                let mark = |x: f32, y: f32| point(bounds.origin.x + px(x * unit), bounds.origin.y + px(y * unit));
                let mut check = PathBuilder::stroke(px(1.4)).with_style(PathStyle::Stroke(StrokeOptions { line_width: 1.4, line_cap: LineCap::Round, ..Default::default() }));
                check.move_to(mark(5.0, 8.2));
                check.line_to(mark(7.1, 10.3));
                check.line_to(mark(11.0, 6.0));
                if let Ok(path) = check.build() {
                    window.paint_path(path, on);
                }
                return;
            }
            // (Eight dashes round, each a third of its share of the circle left open.)
            const DASHES: usize = 8;
            let share = std::f32::consts::TAU / DASHES as f32;
            for n in 0..DASHES {
                let from = n as f32 * share + share * 0.18;
                let to = from + share * 0.64;
                let mut dash = PathBuilder::stroke(stroke).with_style(PathStyle::Stroke(StrokeOptions { line_width: f32::from(stroke), line_cap: LineCap::Round, ..Default::default() }));
                dash.move_to(at(from));
                dash.arc_to(point(r, r), px(0.), false, true, at(to));
                if let Ok(path) = dash.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .flex_none()
    .size(size)
}

/// A point an offer makes (a plan, a way to add a computer): a small check, then its words.
/// `accent`: on the card to look at first, the check in the accent; else in success.
pub fn point(words: impl Into<SharedString>, accent: bool, cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    let check = if accent { c.accent_text } else { c.success };
    div()
        .flex()
        .items_start()
        .gap(space::S2)
        .child(div().flex_none().pt(px(3.)).child(Icon::new(IconName::Check).size(IconSize::XSmall).color(check)))
        .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text).child(words.into()))
}

/// A spinner: a turning arc, for work in progress. It turns in the frame already drawn, so it never
/// draws its window again, and all of them turn together. Holds still when the system asks for less
/// motion (GPUI does that itself). Tests find it by its id.
pub fn spinner(id: impl Into<ElementId>, size: IconSize, color: Hsla) -> impl IntoElement {
    let id: ElementId = id.into();
    let selector = id.to_string();
    svg()
        .debug_selector(move || selector)
        .path(IconName::Spinner.path_at(size))
        .size(size.pixels())
        .flex_none()
        .text_color(color)
        .with_timed_transformation(crate::motion::spin())
}

/// An icon turning in place while its work runs (a ↻ while it refreshes), as a spinner turns;
/// still where the system asks for less motion. Tests find it by its id.
pub fn turning(id: impl Into<ElementId>, icon: IconName, size: IconSize, color: Hsla) -> impl IntoElement {
    let id: ElementId = id.into();
    let selector = id.to_string();
    svg()
        .debug_selector(move || selector)
        .path(icon.path_at(size))
        .size(size.pixels())
        .flex_none()
        .text_color(color)
        .with_timed_transformation(crate::motion::spin())
}

/// A read that's quicker says nothing.
pub(crate) const LOADING_SHOWS_AFTER: Duration = Duration::from_millis(200);

fn loading_is_visible(elapsed: Duration) -> bool {
    elapsed >= LOADING_SHOWS_AFTER
}

/// Where it's drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
enum LoadingForm {
    /// A region of a page or a list: its words, pulsing once the read is slow.
    Region,
    /// In a picture's or a file's place, as [`crate::Empty::tile`]: the tile, a spinner and its words.
    Tile,
    /// Over the picture viewer's dark chrome, as [`crate::Empty::viewer`]: a spinner and its words.
    Viewer,
}

/// Quiet progress for a region being read. Brief reads stay invisible.
///
/// In a picture's or a file's place ([`Self::tile`]) and in the viewer ([`Self::viewer`]) it's a
/// spinner over its words instead, shown at once: the room for what's coming is kept from the
/// start, so a tile never appears late and pushes what's under it.
#[derive(IntoElement)]
pub struct LoadingLabel {
    id: ElementId,
    words: SharedString,
    fill: bool,
    compact: bool,
    dense: bool,
    flush: bool,
    form: LoadingForm,
}

impl LoadingLabel {
    pub fn new(id: impl Into<ElementId>, words: impl Into<SharedString>) -> Self {
        Self { id: id.into(), words: words.into(), fill: false, compact: false, dense: false, flush: false, form: LoadingForm::Region }
    }
    /// Occupy the remaining space of a column.
    pub fn fill(mut self) -> Self { self.fill = true; self }

    /// A quiet placeholder inside one list row.
    pub fn compact(mut self) -> Self { self.compact = true; self }

    /// One quiet line in a dense list (the sidebar, a menu), at its start, where
    /// [`crate::Empty::dense`]'s words sit.
    pub fn dense(mut self) -> Self { self.dense = true; self }

    /// One quiet line among others of a text or a list of its own, flush with them.
    pub fn flush(mut self) -> Self { self.flush = true; self }

    /// In a picture's or a file's place, filling the room kept for it: the tile, a spinner and
    /// its words (the picture's name).
    pub fn tile(mut self) -> Self { self.form = LoadingForm::Tile; self }

    /// Over a picture opened in the viewer, whose chrome is dark in every theme.
    pub fn viewer(mut self) -> Self { self.form = LoadingForm::Viewer; self }
}

impl RenderOnce for LoadingLabel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let selector = self.id.to_string();
        let spinner_id = SharedString::from(format!("{selector}-spinner"));
        match self.form {
            LoadingForm::Tile => {
                return div()
                    .debug_selector(move || selector)
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(space::S1_5)
                    .p(space::S3)
                    .rounded(crate::group::TILE_CORNERS)
                    .bg(c.sunken)
                    .child(spinner(spinner_id, IconSize::Nav, c.text_faint))
                    .child(div().max_w_full().truncate().text_ui(TypeSize::Caption).text_color(c.text_muted).child(self.words))
                    .into_any_element();
            }
            LoadingForm::Viewer => {
                return div()
                    .debug_selector(move || selector)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(space::S2)
                    .child(spinner(spinner_id, IconSize::Card, c.viewer.text))
                    .child(div().text_ui(TypeSize::Caption).text_color(c.viewer.text_muted).child(self.words))
                    .into_any_element();
            }
            LoadingForm::Region => {}
        }
        let started = *window.use_keyed_state((self.id.clone(), "started"), cx, |_, _| std::time::Instant::now()).read(cx);
        let color = cx.theme().colors.text_muted;
        // (A read that's quick says nothing.)
        let pulse = crate::motion::pulse(window, cx);
        let strength = if !cx.reduce_motion() && !loading_is_visible(started.elapsed()) { 0. } else { pulse };
        div().debug_selector(move || selector).w_full().flex().items_center()
            .when(self.dense, |d| d.px(space::S2).py(space::S1_5))
            .when(!self.dense && !self.flush, |d| d.min_h(px(if self.compact { 24. } else { 160. })).justify_center())
            .when(self.fill, |d| d.flex_1().h_full().min_h_0())
            .text_ui(TypeSize::Small).text_color(color).child(self.words)
            .opacity(strength)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_waits_for_slow_reads() {
        assert!(!loading_is_visible(Duration::ZERO));
        assert!(!loading_is_visible(Duration::from_millis(199)));
        assert!(loading_is_visible(Duration::from_millis(200)));
        assert!(loading_is_visible(Duration::from_secs(2)));
    }
}
