//! What a picker says about its list being read again: [`PickerRefresh`], the button at the end of
//! its search, and [`PickerLine`], the line under its list.
//!
//! The button takes no room of its own. Its states: at rest (when it was last checked is in its
//! tooltip); under way (it turns, and a press does nothing); just answered with nothing to act on
//! (a word or two beside it, which its owner takes away again); off.
//!
//! The line is only for what the person can act on. It stands at the picker's foot, one height in
//! every state ([`crate::picker::PICKER_HEADER`], the divider over it in it); its owner takes that
//! height from the list, so the picker never moves. Its states: an answer (a title, a quiet line
//! under it, an action); something that didn't work (the warning icon); under way (a spinner).
//!
//! (Under the window's search it's a quiet note, [`PickerLine::note`].)
//!
//! The words are their owner's: this draws them, and decides nothing.

use gpui::{
    App, ClickEvent, InteractiveElement, IntoElement, ParentElement as _, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    Button, ButtonSize, ShownState, Icon, IconName, IconSize,
    picker::PICKER_HEADER,
    popover::content_side,
    theme::{ActiveTheme, StyledType, TypeSize, scaled, space},
};

/// How a line is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineTone {
    #[default]
    Plain,
    /// It didn't work.
    Warning,
    /// Under way.
    Busy,
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// The button that reads a picker's list again, for [`crate::SearchField::trailing`]. Tests find it
/// by `id`, its icon while it turns by `{id}-turning`, and what it says by `{id}-note`.
#[derive(IntoElement)]
pub struct PickerRefresh {
    id: SharedString,
    label: SharedString,
    detail: Option<SharedString>,
    keys: Option<SharedString>,
    note: Option<SharedString>,
    turning: bool,
    on_click: Option<Handler>,
}

impl PickerRefresh {
    /// `label`: what it does, in words. It's off until [`Self::on_click`].
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self { id: id.into(), label: label.into(), detail: None, keys: None, note: None, turning: false, on_click: None }
    }

    /// How the list stands, after its label in the tooltip and to a screen reader.
    pub fn detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into);
        self
    }

    pub fn keys(mut self, keys: impl Into<SharedString>) -> Self {
        self.keys = Some(keys.into());
        self
    }

    /// What it's doing or what came of it, beside it.
    pub fn note(mut self, note: Option<impl Into<SharedString>>) -> Self {
        self.note = note.map(Into::into);
        self
    }

    /// Under way: it keeps the keyboard, and a press does nothing.
    pub fn turning(mut self, turning: bool) -> Self {
        self.turning = turning;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for PickerRefresh {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let id = self.id.clone();
        let says: SharedString = match &self.detail {
            Some(detail) => format!("{} · {detail}", self.label).into(),
            None => self.label,
        };
        let button = Button::icon_only(id.clone(), IconName::Refresh, says.clone()).accessible_name(says).ghost().size(ButtonSize::Small).keeps_focus();
        let button = match self.keys {
            Some(keys) => button.tooltip_keys(keys),
            None => button,
        };
        let button = match self.on_click {
            _ if self.turning => button.leading(crate::small::turning(SharedString::from(format!("{id}-turning")), IconName::Refresh, IconSize::Nav, c.icon)),
            Some(handler) => button.on_click(handler),
            None => button.disabled(true),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S1)
            .children(self.note.map(|note| {
                let selector = format!("{id}-note");
                div().debug_selector(move || selector).whitespace_nowrap().text_ui(TypeSize::Caption).text_color(c.text_muted).child(note)
            }))
            .child(button)
    }
}

/// One picker's line. Tests find it by `id`, its words by `{id}-title` and `{id}-detail`, and its
/// action by `{id}-action`.
#[derive(IntoElement)]
pub struct PickerLine {
    id: SharedString,
    tone: LineTone,
    title: SharedString,
    detail: Option<SharedString>,
    action: Option<(SharedString, Handler)>,
    acting: bool,
    walked: bool,
    note: Option<IconName>,
}

impl PickerLine {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self { id: id.into(), tone: LineTone::Plain, title: title.into(), detail: None, action: None, acting: false, walked: false, note: None }
    }

    pub fn tone(mut self, tone: LineTone) -> Self {
        self.tone = tone;
        self
    }

    /// A quiet line under the title.
    pub fn detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into);
        self
    }

    /// The one thing to do about it.
    pub fn action(mut self, label: impl Into<SharedString>, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.action = Some((label.into(), Box::new(handler)));
        self
    }

    /// A quiet note under a [`crate::PickerList::roomy`] list instead, `icon` before it: small words
    /// that wrap, so it's as tall as they need.
    pub fn note(mut self, icon: IconName) -> Self {
        self.note = Some(icon);
        self
    }

    /// The keyboard is on its action: Return presses it.
    pub fn walked(mut self, walked: bool) -> Self {
        self.walked = walked;
        self
    }

    /// Its action was pressed and is on its way.
    pub fn acting(mut self, acting: bool) -> Self {
        self.acting = acting;
        self
    }
}

impl RenderOnce for PickerLine {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let id = self.id.clone();
        let part = |name: &str| SharedString::from(format!("{id}-{name}"));
        let selector = |name: &str| {
            let selector = format!("{id}-{name}");
            move || selector.clone()
        };
        let lead = match self.tone {
            LineTone::Busy => Some(crate::small::spinner(part("spinner"), IconSize::Nav, c.text_muted).into_any_element()),
            LineTone::Warning => Some(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element()),
            LineTone::Plain => self.note.map(|icon| Icon::new(icon).size(IconSize::Nav).color(c.icon).into_any_element()),
        };
        let note = self.note.is_some();
        let side = if note { space::S4 } else { content_side() };
        let whole = self.detail.as_ref().map(|detail| SharedString::from(format!("{}. {detail}", self.title)));
        div()
            .id(id.clone())
            .debug_selector({
                let id = id.clone();
                move || id.to_string()
            })
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .when(!note, |d| d.h(scaled(PICKER_HEADER)))
            .child(crate::Divider::horizontal())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .gap(space::S2)
                    .pl(side)
                    .pr(side)
                    .when(note, |d| d.py(space::S2))
                    .children(lead.map(|lead| div().flex_none().w(px(16.)).flex().justify_center().child(lead)))
                    .child(
                        div()
                            .id(part("words"))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .debug_selector(selector("title"))
                                    .map(|d| if note { d.text_ui(TypeSize::Caption).text_color(c.text_muted) } else { d.truncate().text_ui(TypeSize::Small).text_color(c.text) })
                                    .child(self.title),
                            )
                            .children(self.detail.map(|detail| div().debug_selector(selector("detail")).truncate().text_ui(TypeSize::Caption).text_color(c.text_muted).child(detail)))
                            // (A reason can be longer than its line.)
                            .when_some(whole, |d, whole| d.tooltip(move |_, cx| crate::menu::Tooltip::new(whole.clone()).build(cx))),
                    )
                    .children(self.action.map(|(label, handler)| {
                        let button = Button::new(part("action"), label).outlined().size(ButtonSize::Row).loading(self.acting).in_place().keeps_focus().on_click(handler);
                        if self.walked { button.shown(ShownState::Focused) } else { button }
                    })),
            )
    }
}
