//! Buttons: primary, secondary, outlined and ghost, in a rounded or pill shape, and icon-only
//! buttons. The one button for a row's end is [`ButtonSize::Row`] and [`ButtonStyle::Outlined`]
//! ([`ButtonStyle::Removal`] for one that takes something away), with a › after its words when it
//! opens a page under this one and a ↗ when it goes somewhere else ([`Button::opens`],
//! [`Button::away`]).
//!
//! Every button shows a wash under the pointer, a deeper one while pressed, and fades when
//! disabled. Buttons are tab stops: a keyboard focus draws the accent ring, and Return or
//! Space presses the focused button (GPUI sends that as a click).

use std::rc::Rc;

use gpui::{
    App, ClickEvent, ElementId, FocusHandle, Hsla, InteractiveElement, IntoElement, ParentElement,
    Pixels, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    icon::{Icon, IconName, IconSize},
    theme::{ActiveTheme, StyledType, TypeSize, radius, space},
};

/// How loud a button is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonStyle {
    /// The one thing to do here: filled, inverted from the surface.
    Primary,
    /// A real choice that isn't the main one: outlined, on the surface's fill.
    #[default]
    Secondary,
    /// A row's action: outlined and clear at rest, filled under the pointer. Off, only its words
    /// and edge fade.
    Outlined,
    /// A round button that stands by itself over a list (Search and + on top of the sidebar): a
    /// soft fill with a hairline inside it, a step deeper while its menu is open.
    Soft,
    /// A row's action that takes something away: red words and a red-tinted edge, clear at rest
    /// and washed red under the pointer. The strong red is its confirmation's
    /// ([`ButtonStyle::Destructive`]).
    Removal,
    /// Quiet actions in toolbars and rows: no fill until the pointer is over it.
    Ghost,
    /// Filled with the accent, for the one action that sends something (the composer's send).
    Accent,
    /// Filled with the danger colour, for what can't be taken back (Discard, Delete).
    Destructive,
    /// On the picture viewer's chrome, which is dark in every theme: the chrome's pill fill and
    /// faint edge, its lighter steps under the pointer (Close, Previous and Next).
    Overlay,
    /// A quiet action inside one of the viewer's pills: no fill until the pointer is over it, the
    /// chrome's muted words (Copy, Save).
    OverlayGhost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonSize {
    /// 24 px tall: dense toolbars and inline marks.
    Small,
    /// 28 px tall, its words at the body's size: at a row's end.
    Row,
    /// 32 px tall: most buttons.
    #[default]
    Medium,
    /// 40 px tall: the call to action on a card or empty page.
    Large,
}

impl ButtonSize {
    pub fn height(self) -> Pixels {
        match self {
            Self::Small => px(24.),
            Self::Row => px(28.),
            Self::Medium => px(32.),
            Self::Large => px(40.),
        }
    }

    fn padding(self, pill: bool) -> Pixels {
        let base = match self {
            Self::Small => space::S2,
            Self::Row => space::S2,
            Self::Medium => space::S3,
            Self::Large => space::S5,
        };
        if pill { base + px(4.) } else { base }
    }

    /// Between its icon, its words and its mark.
    fn gap(self) -> Pixels {
        match self {
            Self::Row => space::S1,
            _ => space::S1_5,
        }
    }

    fn type_size(self) -> TypeSize {
        match self {
            Self::Small => TypeSize::Caption,
            Self::Row => TypeSize::Body,
            Self::Medium => TypeSize::Small,
            Self::Large => TypeSize::Body,
        }
    }
}

/// Where a button leads, said by a mark after its words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Leads {
    /// It does its thing here.
    #[default]
    Here,
    /// It opens a page under this one: ›.
    Opens,
    /// It goes somewhere else (another view, the browser, another app): ↗.
    Away,
}

/// A state a button can be shown in without the pointer, so the gallery and tests can show
/// every state side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShownState {
    Hovered,
    Pressed,
    Focused,
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A button with a label, and optionally an icon before it and a shortcut after it.
#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: Option<SharedString>,
    icon: Option<IconName>,
    icon_after: Option<IconName>,
    leads: Leads,
    shortcut: Option<SharedString>,
    style: ButtonStyle,
    size: ButtonSize,
    icon_size: IconSize,
    icon_color: Option<Hsla>,
    pill: bool,
    square: bool,
    disabled: bool,
    loading: bool,
    in_place: bool,
    selected: bool,
    full_width: bool,
    hanging: bool,
    /// Its icon and words from its start, as a menu's row has them (else centred).
    start: bool,
    truncate_at: Option<Pixels>,
    focus: Option<FocusHandle>,
    /// Its words in the second level and regular weight (a ghost button that says where you are,
    /// like the title bar's computer, rather than what to do).
    quiet: bool,
    shown: Option<ShownState>,
    tooltip: Option<SharedString>,
    accessible_name: Option<SharedString>,
    /// The keys that do the same, shown in its tooltip.
    tooltip_keys: Option<SharedString>,
    /// A mark of the screen's in the icon's place (a provider's mark, a face, a spinner that
    /// doesn't stop presses).
    leading: Option<gpui::AnyElement>,
    /// Quieter words after its label (a model's effort), the last to give up room.
    detail: Option<SharedString>,
    /// A small dot at its top corner: something here wants you.
    dot: Option<Hsla>,
    label_size: Option<TypeSize>,
    label_color: Option<Hsla>,
    regular: bool,
    said: bool,
    /// A press leaves the keyboard where it was (see `keeps_focus`).
    keeps_focus: bool,
    tab_stop: bool,
    shrinks: bool,
    label_max_w: Option<Pixels>,
    /// What tests find its label and detail by, where they read the words (`model-chip-name-…`).
    label_selector: Option<String>,
    detail_selector: Option<String>,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: Some(label.into()),
            icon: None,
            icon_after: None,
            leads: Leads::Here,
            shortcut: None,
            style: ButtonStyle::default(),
            size: ButtonSize::default(),
            icon_size: IconSize::Nav,
            icon_color: None,
            pill: false,
            square: false,
            disabled: false,
            loading: false,
            in_place: false,
            selected: false,
            full_width: false,
            hanging: false,
            start: false,
            truncate_at: None,
            focus: None,
            quiet: false,
            shown: None,
            tooltip: None,
            accessible_name: None,
            tooltip_keys: None,
            leading: None,
            detail: None,
            dot: None,
            label_size: None,
            label_color: None,
            regular: false,
            said: false,
            keeps_focus: false,
            tab_stop: true,
            shrinks: false,
            label_max_w: None,
            label_selector: None,
            detail_selector: None,
            on_click: None,
        }
    }

    /// A square button with only a mark of the screen's (a face, a coloured icon, a spinner it
    /// can still be pressed during). Give it a tooltip: it's the button's only words.
    pub fn mark_only(id: impl Into<ElementId>, mark: impl IntoElement, label: impl Into<SharedString>) -> Self {
        let mut button = Self::new(id, "");
        button.label = None;
        button.leading = Some(mark.into_any_element());
        button.square = true;
        button.style = ButtonStyle::Ghost;
        button.tooltip = Some(label.into());
        button
    }

    /// A square button with only an icon. Give it a tooltip: it's the button's only words.
    pub fn icon_only(id: impl Into<ElementId>, icon: IconName, label: impl Into<SharedString>) -> Self {
        let mut button = Self::new(id, "");
        button.label = None;
        button.icon = Some(icon);
        button.square = true;
        button.style = ButtonStyle::Ghost;
        button.tooltip = Some(label.into());
        button
    }

    pub fn style(mut self, style: ButtonStyle) -> Self {
        self.style = style;
        self
    }

    pub fn primary(self) -> Self {
        self.style(ButtonStyle::Primary)
    }

    pub fn ghost(self) -> Self {
        self.style(ButtonStyle::Ghost)
    }

    pub fn outlined(self) -> Self {
        self.style(ButtonStyle::Outlined)
    }

    pub fn soft(self) -> Self {
        self.style(ButtonStyle::Soft)
    }

    /// Its menu is open: one that has a fill at rest shows it.
    pub(crate) fn menu_open(self, open: bool) -> Self {
        if open && self.style == ButtonStyle::Soft { self.selected(true) } else { self }
    }

    pub fn removal(self) -> Self {
        self.style(ButtonStyle::Removal)
    }

    /// It opens a page under this one: a › after its words.
    pub fn opens(mut self) -> Self {
        self.leads = Leads::Opens;
        self
    }

    /// It goes somewhere else: a ↗ after its words.
    pub fn away(mut self) -> Self {
        self.leads = Leads::Away;
        self
    }

    pub fn leads(mut self, leads: Leads) -> Self {
        self.leads = leads;
        self
    }

    pub fn destructive(self) -> Self {
        self.style(ButtonStyle::Destructive)
    }

    pub fn accent(self) -> Self {
        self.style(ButtonStyle::Accent)
    }

    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    /// The icon's size (16 px in the title bar and toolbars); the button keeps its size.
    pub fn icon_size(mut self, size: IconSize) -> Self {
        self.icon_size = size;
        self
    }

    /// Match the icon and its loading spinner to adjacent text.
    pub fn icon_color(mut self, color: Hsla) -> Self {
        self.icon_color = Some(color);
        self
    }

    /// Fully rounded: the shape for calls to action.
    pub fn pill(mut self) -> Self {
        self.pill = true;
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn icon_after(mut self, icon: IconName) -> Self {
        self.icon_after = Some(icon);
        self
    }

    /// A key hint drawn in a keycap after the label, like Return on a dialog's main button.
    pub fn shortcut(mut self, keys: impl Into<SharedString>) -> Self {
        self.shortcut = Some(keys.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Working: a spinner takes the icon's place and presses do nothing until it's done.
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// While it's working, its spinner turns where its words were and it keeps its width, so
    /// nothing beside it moves. For a button whose words say nothing new while it works.
    pub fn in_place(mut self) -> Self {
        self.in_place = true;
        self
    }

    /// On, for buttons that toggle (a segment that's chosen, a filter that's applied).
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// A ghost button under words, its icon in line with their edge: its own room hangs past it.
    pub fn hanging(mut self) -> Self {
        self.hanging = true;
        self
    }

    /// A ghost button's words quieter: the second level of text, regular weight (other styles
    /// take only the weight).
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Fill the row, letting the words give way to the icon and end marks.
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Its icon and words from its start, as a menu's row has them.
    pub fn align_start(mut self) -> Self {
        self.start = true;
        self
    }

    /// Caps the button's width and ellipsizes its label to keep the icons visible.
    pub fn truncate_at(mut self, width: Pixels) -> Self {
        self.truncate_at = Some(width);
        self
    }

    pub fn track_focus(mut self, focus: FocusHandle) -> Self {
        self.focus = Some(focus);
        self
    }

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// Name a graphical control for assistive technology.
    pub fn accessible_name(mut self, name: impl Into<SharedString>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }

    /// The keys that do the same, shown after its tooltip's words ("⇧⌘M").
    pub fn tooltip_keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.tooltip_keys = Some(keys.into());
        self
    }

    /// Shows the button as if hovered, pressed or focused (for the gallery and tests).
    pub fn shown(mut self, state: ShownState) -> Self {
        self.shown = Some(state);
        self
    }

    /// A mark of the screen's in the icon's place: a provider's mark, a face, a coloured icon, a
    /// spinner the button can still be pressed during (unlike [`Self::loading`]).
    pub fn leading(mut self, mark: impl IntoElement) -> Self {
        self.leading = Some(mark.into_any_element());
        self
    }

    /// Quieter words after its label ("Opus 5.5 High": the effort). In a row that's short of
    /// room the label gives way first ([`Self::shrinks`]).
    pub fn detail(mut self, words: impl Into<SharedString>) -> Self {
        let words: SharedString = words.into();
        self.detail = (!words.is_empty()).then_some(words);
        self
    }

    /// A small dot at its top corner, in `color`: something here wants you (an update offered,
    /// a mode held back for now).
    pub fn dot(mut self, color: Hsla) -> Self {
        self.dot = Some(color);
        self
    }

    /// What it's called on screen, if it has words.
    pub fn words(&self) -> Option<&SharedString> {
        self.label.as_ref()
    }

    /// Its words' size, where the place sets one (a composer row's chips are at the small size
    /// in a small button).
    pub fn label_size(mut self, size: TypeSize) -> Self {
        self.label_size = Some(size);
        self
    }

    /// Its words' colour, where they say something (a date that's past, in the danger colour).
    pub fn label_color(mut self, color: Hsla) -> Self {
        self.label_color = Some(color);
        self
    }

    /// Its words at the regular weight: a choice on a row that reads as words (the model, the
    /// mode), rather than an action.
    pub fn regular(mut self) -> Self {
        self.regular = true;
        self
    }

    /// It only says what's so, in the button's shape so it lines up with its neighbours: no wash,
    /// no pointer, not a tab stop (its tooltip still says why).
    pub fn said(mut self) -> Self {
        self.said = true;
        self
    }

    /// Whether Tab stops at it (it does): not at one that shows only on the row you're on.
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.tab_stop = tab_stop;
        self
    }

    /// A press leaves the keyboard where it was: a tool over something being written (a
    /// picture's actions in a description) that mustn't take the typing away. Tab still reaches it.
    pub fn keeps_focus(mut self) -> Self {
        self.keeps_focus = true;
        self
    }

    /// In a tight row it can give up even its usual minimum (a square the height of the button).
    pub fn shrinks(mut self) -> Self {
        self.shrinks = true;
        self
    }

    /// The widest its label gets before it's cut off.
    pub fn label_max_w(mut self, width: Pixels) -> Self {
        self.label_max_w = Some(width);
        self
    }

    /// The debug selector tests find its label by, where they read its words.
    pub fn label_selector(mut self, selector: impl Into<String>) -> Self {
        self.label_selector = Some(selector.into());
        self
    }

    /// The debug selector tests find its detail by.
    pub fn detail_selector(mut self, selector: impl Into<String>) -> Self {
        self.detail_selector = Some(selector.into());
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

struct Look {
    fill: Option<Hsla>,
    hover: Hsla,
    pressed: Hsla,
    text: Hsla,
    border: Option<Hsla>,
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let c = &theme.colors;
        let look = match self.style {
            ButtonStyle::Primary => Look {
                fill: Some(c.primary),
                hover: c.primary_hover,
                pressed: c.primary_pressed,
                text: c.text_on_primary,
                border: None,
            },
            ButtonStyle::Accent => Look {
                fill: Some(c.accent),
                hover: c.accent_hover,
                pressed: c.accent_pressed,
                text: c.text_on_accent,
                border: None,
            },
            ButtonStyle::Destructive => Look {
                fill: Some(c.danger_fill),
                hover: c.danger_hover,
                pressed: c.danger_pressed,
                text: c.text_on_accent,
                border: None,
            },
            ButtonStyle::Secondary => Look {
                fill: Some(if self.selected { c.selected } else { c.surface }),
                hover: c.hover,
                pressed: c.pressed,
                text: c.text,
                border: Some(c.border_strong),
            },
            ButtonStyle::Outlined => Look {
                fill: self.selected.then_some(c.selected),
                hover: c.hover,
                pressed: c.pressed,
                text: c.text,
                border: Some(c.border_strong),
            },
            ButtonStyle::Soft => Look { fill: Some(soft_fill(c, self.selected)), hover: c.hover, pressed: c.pressed, text: c.text, border: None },
            ButtonStyle::Removal => Look { fill: None, hover: c.removal.hover, pressed: c.removal.pressed, text: c.danger, border: Some(c.removal.edge) },
            ButtonStyle::Ghost => Look {
                fill: self.selected.then_some(c.selected),
                hover: c.hover,
                pressed: c.pressed,
                text: if self.quiet { c.text_muted } else if self.selected || self.label.is_some() { c.text } else { c.icon },
                border: None,
            },
            ButtonStyle::Overlay => Look {
                fill: Some(c.viewer.pill),
                hover: c.viewer.pill_hover,
                pressed: c.viewer.pill_pressed,
                text: c.viewer.text,
                border: Some(c.viewer.ink.opacity(0.16)),
            },
            ButtonStyle::OverlayGhost => Look {
                fill: None,
                hover: c.viewer.ink.opacity(0.14),
                pressed: c.viewer.ink.opacity(0.22),
                text: c.viewer.text_muted,
                border: None,
            },
        };
        let look = match self.label_color {
            Some(text) => Look { text, ..look },
            None => look,
        };
        let washes = matches!(self.style, ButtonStyle::Secondary | ButtonStyle::Outlined | ButtonStyle::Soft | ButtonStyle::Ghost);
        // (An outlined one that's off fades only its words and edge, never the whole of it.)
        let soft_off = self.disabled && matches!(self.style, ButtonStyle::Outlined | ButtonStyle::Removal);
        let look = if soft_off { Look { fill: None, text: c.text_faint, border: Some(c.border), ..look } } else { look };
        let height = self.size.height();
        let rounding = if self.pill { radius::PILL } else { radius::NAV };
        let ring = c.focus_ring;
        let accent = c.accent;
        let gap = if self.style == ButtonStyle::Soft { c.sidebar } else { c.surface };
        let on_fill = matches!(self.style, ButtonStyle::Primary | ButtonStyle::Accent | ButtonStyle::Destructive).then_some(look.text);
        // A ghost button's icons are drawn as the rows' are: the icon grey at rest,
        // a step up when it's on (its wash says so), never the text's near-black.
        let icon_color = self.icon_color.unwrap_or(match self.style {
            ButtonStyle::Ghost if self.selected => c.icon_on,
            ButtonStyle::Ghost => c.icon,
            ButtonStyle::Overlay | ButtonStyle::OverlayGhost => look.text,
            _ => look.text,
        });
        let detail_color = match self.style {
            ButtonStyle::Overlay | ButtonStyle::OverlayGhost => c.viewer.text_muted,
            ButtonStyle::Primary | ButtonStyle::Accent | ButtonStyle::Destructive => look.text.opacity(0.75),
            _ => c.text_muted,
        };
        let said = self.said;
        // Where it leads, quieter than its words (a removal's and an off one's in their colour).
        let mark_color = match self.style {
            ButtonStyle::Outlined | ButtonStyle::Removal | ButtonStyle::Secondary | ButtonStyle::Ghost if !soft_off => c.text_muted,
            _ => look.text,
        };
        let mark = match self.leads {
            Leads::Here => None,
            Leads::Opens => Some(IconName::ChevronRight),
            Leads::Away => Some(IconName::External),
        };
        // Found by `{id}-opens` or `{id}-away` in tests (tests assert which mark a button has).
        let mark_selector = match self.leads {
            Leads::Here => None,
            Leads::Opens => Some(format!("{}-opens", self.id)),
            Leads::Away => Some(format!("{}-away", self.id)),
        };
        let disabled = self.disabled;

        // What a screen reader calls it: its own name for that, else its words, else what its mark
        // means.
        let named = self.accessible_name.or_else(|| match (&self.label, &self.detail) {
            (Some(label), Some(detail)) => Some(format!("{label} {detail}").into()),
            (label, _) => label.clone().or_else(|| self.tooltip.clone()),
        });

        // Found by its id in tests (`debug_bounds`), its dot as `{id}-dot`.
        let selector = self.id.to_string();
        let dot_selector = format!("{selector}-dot");
        let mut button = div()
            .id(self.id)
            .debug_selector(move || selector)
            .when(!said, |button| button.role(gpui::Role::Button))
            .when_some(named, |button, name| button.aria_label(name))
            .when_some(self.focus.as_ref(), |button, focus| button.track_focus(focus))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(self.size.gap())
            .h(height)
            .rounded(rounding)
            .text_ui(self.label_size.unwrap_or(self.size.type_size()))
            .font_weight(if self.quiet || self.regular { crate::theme::REGULAR } else { crate::theme::MEDIUM })
            .text_color(look.text)
            .whitespace_nowrap()
            .when(self.dot.is_some() || (self.in_place && self.loading), |d| d.relative())
            // A row may squeeze a text button even without an explicit width cap.
            // Keep its height in columns and leave icon-only buttons at their own size.
            .when(self.label.is_some(), |d| {
                d.flex_shrink_1().min_h(height).min_w(if self.shrinks { px(0.) } else { height })
            });

        if self.square {
            button = button.w(height);
        } else {
            button = button.px(self.size.padding(self.pill));
        }
        if self.full_width {
            button = button.w_full();
        }
        if self.hanging {
            // (Its edge, its padding, and the empty side of a chevron's own square.)
            let chevron = if self.icon == Some(IconName::ChevronLeft) { px(5.) } else { px(0.) };
            button = button.ml(-(self.size.padding(self.pill) + px(1.) + chevron));
        }
        if self.start {
            button = button.justify_start().px(crate::popover::bordered_row_side());
        }
        if let Some(fill) = look.fill {
            button = button.bg(fill);
        }
        // Every button has a 1 px edge, transparent unless it's outlined, so the focus ring can
        // take it over without moving anything.
        button = button
            .border_1()
            .border_color(look.border.unwrap_or(gpui::transparent_black()))
            .when(self.style == ButtonStyle::Soft, |button| button.shadow(hairline(c.selected)));

        // Washes sit on top of the fill for outlined and ghost buttons; filled buttons change
        // their fill instead.
        let pressed_fill = if washes { look.fill.map_or(look.pressed, |f| blend(f, look.pressed)) } else { look.pressed };
        let hover_fill = if washes { look.fill.map_or(look.hover, |f| blend(f, look.hover)) } else { look.hover };

        let filled = look.fill.is_some();
        if said {
            // (Only words: nothing to press, no wash, not a stop for Tab.)
        } else if soft_off {
            button = button.cursor_default();
        } else if disabled {
            button = button.opacity(0.4).cursor_default();
        } else if self.loading {
            button = button.cursor_default();
        } else {
            match self.shown {
                Some(ShownState::Hovered) => button = button.bg(hover_fill),
                Some(ShownState::Pressed) => button = button.bg(pressed_fill),
                Some(ShownState::Focused) => {
                    button = focus_style(button, accent, ring, gap, look.fill.is_some(), hover_fill)
                }
                None => {}
            }
            button = button
                .cursor_pointer()
                .tab_index(0)
                .tab_stop(self.tab_stop)
                .hover(move |s| s.bg(hover_fill))
                .active(move |s| s.bg(pressed_fill))
                .focus_visible(move |s| focus_style(s, accent, ring, gap, filled, hover_fill));
            if self.keeps_focus {
                // (Its own press listener runs before the one that would focus it.)
                button = button.on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default());
            }
            if let Some(handler) = self.on_click {
                button = button.on_click(move |event, window, cx| handler(event, window, cx));
            }
        }
        let reveal_label = self.tooltip.is_none();
        // (Empty words are no tooltip: one that's open says nothing over itself.)
        if let Some(text) = self.tooltip.filter(|text| !text.is_empty()) {
            let keys = self.tooltip_keys.clone();
            button = button.tooltip(move |_window, cx| {
                let tip = crate::menu::Tooltip::new(text.clone());
                match &keys {
                    Some(keys) => tip.shortcut(keys.clone()),
                    None => tip,
                }
                .build(cx)
            });
        }

        let size = self.icon_size;
        let in_place = self.loading && self.in_place && self.label.is_some();
        let turning = in_place.then(|| div().absolute().inset_0().flex().items_center().justify_center().child(crate::small::spinner("loading", size, icon_color)));
        let leading = if self.loading && !in_place {
            Some(crate::small::spinner("loading", size, icon_color).into_any_element())
        } else if let Some(mark) = self.leading {
            Some(div().flex().flex_none().items_center().child(mark).into_any_element())
        } else {
            self.icon.map(|i| Icon::new(i).size(size).color(icon_color).into_any_element())
        };
        let label_max_w = self.label_max_w;
        let dot = self.dot.map(|color| {
            // (Over an icon-only button's mark, at its corner; on one with words, at its own.)
            // (A small one's mark comes closer to that corner.)
            let small = self.size == ButtonSize::Small;
            let inset = if self.square { px(if small { 1. } else { 4. }) } else { px(3.) };
            div().debug_selector(move || dot_selector).absolute().top(inset).right(inset).child(crate::marks::StatusDot::new(color).size(if self.square && !small { crate::marks::DotSize::Medium } else { crate::marks::DotSize::Small }))
        });
        let (label_selector, detail_selector) = (self.label_selector, self.detail_selector);
        button
            .when_some(self.truncate_at, |button, width| button.max_w(width))
            .children(leading)
            .children(self.label.map(|label| {
                // Ask the actual shaped line on hover. A width estimate misses ligatures,
                // emoji and fallback fonts, and would need to account for every sibling.
                let words = if reveal_label && !in_place {
                    let text = gpui::StyledText::new(label.clone());
                    let layout = text.layout().clone();
                    gpui::InteractiveText::new("button-label", text)
                        .tooltip(move |_, _, cx| {
                            (layout.text() != label.as_str()).then(|| crate::menu::Tooltip::label(label.clone()).build(cx))
                        })
                        .into_any_element()
                } else {
                    label.into_any_element()
                };
                div()
                    .when(in_place, |d| d.opacity(0.))
                    .when_some(label_selector, |d, selector| d.debug_selector(move || selector))
                    .min_w_0()
                    .flex_shrink_1()
                    .truncate()
                    .when(self.full_width && !self.start, |d| d.text_center())
                    .when_some(label_max_w, |d, w| d.max_w(w))
                    .child(words)
                    .into_any_element()
            }))
            .children(self.detail.map(|detail| {
                div()
                    .when_some(detail_selector, |d, selector| d.debug_selector(move || selector))
                    .min_w_0()
                    .flex_shrink(0.001)
                    .truncate()
                    .font_weight(crate::theme::REGULAR)
                    .text_color(detail_color)
                    .child(detail)
            }))
            .children(self.icon_after.map(|i| Icon::new(i).size(size).color(icon_color)))
            .children(mark.map(|i| div().flex_none().when_some(mark_selector, |d, selector| d.debug_selector(move || selector)).child(Icon::new(i).size(IconSize::Nav).color(mark_color))))
            .children(self.shortcut.map(|keys| {
                let cap = crate::keys::KeyCap::new(keys).faint(disabled);
                match on_fill {
                    Some(text) => cap.on_fill(text),
                    None => cap,
                }
            }))
            .children(turning)
            .children(dot)
    }
}

/// Keys as this system writes them: as given (the Mac's ⌘⌥⇧⌃) on a Mac; on Windows and Linux
/// `Ctrl+`, `Alt+` and `Shift+` in their place, where ⌘'s bindings are Ctrl's (`kuvo::bind_keys`),
/// and the keys by their names (Enter, Backspace).
pub fn keys_said(keys: SharedString) -> SharedString {
    if cfg!(target_os = "macos") {
        return keys;
    }
    keys_off_the_mac(&keys).into()
}

/// The Mac's keys, as Windows and Linux write them: `⇧⌘↩` is `Ctrl+Shift+Enter`, `⌘Return`
/// `Ctrl+Enter`. Words around them stay ("Send (⌘Return)": each run of keys is said on its own).
pub fn keys_off_the_mac(text: &str) -> String {
    const HELD: [char; 4] = ['⌘', '⌥', '⇧', '⌃'];
    let key_name = |key: char| match key {
        '↩' | '↵' => Some("Enter"),
        '⌫' => Some("Backspace"),
        '⌦' => Some("Delete"),
        '⇥' => Some("Tab"),
        '⎋' => Some("Esc"),
        '↖' => Some("Home"),
        '↘' => Some("End"),
        '⇞' => Some("PgUp"),
        '⇟' => Some("PgDn"),
        _ => None,
    };
    let mut said = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(|ch: char| HELD.contains(&ch) || key_name(ch).is_some()) {
        said.push_str(&rest[..start]);
        let run = &rest[start..];
        let held_end = run.find(|ch: char| !HELD.contains(&ch)).unwrap_or(run.len());
        let held = &run[..held_end];
        // (Written Ctrl, Alt, Shift, whatever order the Mac's are in.)
        for (glyphs, name) in [(&['⌘', '⌃'][..], "Ctrl+"), (&['⌥'][..], "Alt+"), (&['⇧'][..], "Shift+")] {
            if held.contains(glyphs) {
                said.push_str(name);
            }
        }
        let after = &run[held_end..];
        let mut chars = after.chars();
        rest = match chars.next() {
            Some(key) if key_name(key).is_some() => {
                said.push_str(key_name(key).unwrap_or_default());
                chars.as_str()
            }
            // (A key spelled out after the held ones: ⌘Return.)
            _ if after.starts_with("Return") && !held.is_empty() => {
                said.push_str("Enter");
                &after["Return".len()..]
            }
            _ => after,
        };
    }
    said.push_str(rest);
    said
}

/// The keyboard focus ring: a 2 px halo outside the edge, so it never moves the layout.
pub fn focus_ring(color: Hsla) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color,
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }]
}

/// How a focused button looks. A filled button gets a ring set off by a 2 px gap, so it shows
/// even on an accent fill; a ghost button (which would show a halo through itself) gets an
/// accent edge and the hover wash.
fn focus_style<S: Styled>(style: S, accent: Hsla, ring: Hsla, gap: Hsla, filled: bool, hover_fill: Hsla) -> S {
    if filled {
        style.shadow(offset_focus_ring(gap, ring))
    } else {
        style.border_color(accent).bg(hover_fill)
    }
}

/// How a line of words that's pressed looks with the keyboard on it: as a ghost button does, an
/// accent edge and the hover wash (a halo would show through it, over its words). The edge is
/// drawn inside, so nothing moves.
pub fn line_focus<S: Styled>(style: S, accent: Hsla, hover_fill: Hsla) -> S {
    style.bg(hover_fill).shadow(vec![gpui::BoxShadow {
        color: accent,
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: true,
    }])
}

/// A [`ButtonStyle::Soft`] button's fill, as a selected row's is on the sidebar; a step deeper while
/// its menu is `open`. (Opaque: a wash over a clear one wouldn't show.)
fn soft_fill(c: &crate::theme::Colors, open: bool) -> Hsla {
    let rest = blend(c.sidebar, c.selected);
    if open { blend(rest, c.pressed) } else { rest }
}

/// Half a point inside an edge.
fn hairline(color: Hsla) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow { color, offset: gpui::point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(0.5), inset: true }]
}

/// A focus ring 2 px out from the edge, with the surface colour in between.
pub fn offset_focus_ring(gap: Hsla, ring: Hsla) -> Vec<gpui::BoxShadow> {
    let spread = |px_: f32, color| gpui::BoxShadow {
        color,
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(px_),
        inset: false,
    };
    // Shadows paint in order, so the gap goes on top of the wider ring.
    vec![spread(4., ring), spread(2., gap)]
}

/// Lays a translucent wash over an opaque fill.
fn blend(base: Hsla, wash: Hsla) -> Hsla {
    base.blend(wash)
}


#[cfg(test)]
mod tests {
    use super::{blend, keys_off_the_mac, soft_fill};
    use crate::theme::{BUILT_IN, Theme};

    /// On every theme, a soft button is told from the sidebar, and pointed at, pressed or with its
    /// menu open from itself at rest.
    #[test]
    fn a_soft_buttons_every_state_has_its_own_fill() {
        for theme in BUILT_IN.iter().map(|theme| Theme::named(theme.id, theme.appearance)) {
            let c = &theme.colors;
            let rest = soft_fill(c, false);
            let far = |a: gpui::Hsla, b: gpui::Hsla| (a.to_rgb().g - b.to_rgb().g).abs() * 255.;
            assert!(far(rest, c.sidebar) > 10., "{}", far(rest, c.sidebar));
            let (hovered, pressed) = (blend(rest, c.hover), blend(rest, c.pressed));
            assert!(far(hovered, rest) > 3. && far(pressed, hovered) > 6. && far(soft_fill(c, true), hovered) > 6., "{} {}", far(hovered, rest), far(pressed, hovered));
        }
    }

    /// Off a Mac, keys are said as Windows and Linux keyboards name them, and the words around
    /// them stay as they are (#5081: "⌘⇧L switches" once read "Ctrl+Shift+Follow System…").
    #[test]
    fn the_macs_keys_are_said_as_windows_and_linux_name_them() {
        for (mac, said) in [
            ("⇧⌘↩", "Ctrl+Shift+Enter"),
            ("⌘Return", "Ctrl+Enter"),
            ("⌥⌘0", "Ctrl+Alt+0"),
            ("⌃2", "Ctrl+2"),
            ("⇧⌘⌫", "Ctrl+Shift+Backspace"),
            ("Archive ⌘⌫", "Archive Ctrl+Backspace"),
            ("Follow System turns with the system’s light and dark. ⌘⇧L switches between them.", "Follow System turns with the system’s light and dark. Ctrl+Shift+L switches between them."),
            ("Send: the agent reads it (Return). ⌘Return queues it.", "Send: the agent reads it (Return). Ctrl+Enter queues it."),
            ("↖", "Home"),
            ("Menu", "Menu"),
        ] {
            assert_eq!(keys_off_the_mac(mac), said, "{mac}");
        }
    }
}
