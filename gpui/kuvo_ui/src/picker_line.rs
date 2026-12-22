//! The line under a picker's list: how the list stands (when it was last checked), its refresh at
//! the end, and what came of the last one, with at most one thing to do about it.
//!
//! It's one height in every state ([`crate::picker::PICKER_HEADER`], the divider over it in it), so
//! neither the list nor the picker moves as it changes. Its states: at rest (one quiet line); under
//! way (a spinner, the refresh off); an answer (a title, a quiet line under it, an action);
//! something that didn't work (the warning icon); nothing known yet (no words).
//!
//! The words are its owner's: this draws them, and decides nothing.

use gpui::{
    App, ClickEvent, InteractiveElement, IntoElement, ParentElement as _, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};

use crate::{
    Button, ButtonSize, Icon, IconName, IconSize,
    picker::PICKER_HEADER,
    popover::content_side,
    theme::{ActiveTheme, StyledType, TypeSize, scaled, space},
};

/// How a line is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineTone {
    /// Nothing to act on: its words muted.
    #[default]
    Quiet,
    Plain,
    /// It didn't work.
    Warning,
    /// Under way.
    Busy,
}

type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// One picker's line. Tests find it by `id`, its words by `{id}-title` and `{id}-detail`, its
/// action by `{id}-action` and its refresh by `{id}-refresh`.
#[derive(IntoElement)]
pub struct PickerLine {
    id: SharedString,
    tone: LineTone,
    title: SharedString,
    detail: Option<SharedString>,
    action: Option<(SharedString, Handler)>,
    refresh: (SharedString, Option<Handler>),
}

impl PickerLine {
    /// `refresh`: what its refresh does, in words. It's off until [`Self::on_refresh`].
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>, refresh: impl Into<SharedString>) -> Self {
        Self { id: id.into(), tone: LineTone::Quiet, title: title.into(), detail: None, action: None, refresh: (refresh.into(), None) }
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

    pub fn on_refresh(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.refresh.1 = Some(Box::new(handler));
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
            LineTone::Quiet | LineTone::Plain => None,
        };
        // (One line alone says how things stand, small; over another it's what happened.)
        let quiet = self.tone == LineTone::Quiet || self.tone == LineTone::Busy && self.detail.is_none();
        let whole = self.detail.as_ref().map(|detail| SharedString::from(format!("{}. {detail}", self.title)));
        let (label, on_refresh) = self.refresh;
        let refresh = Button::icon_only(part("refresh"), IconName::Refresh, label).ghost().size(ButtonSize::Small);
        let refresh = match on_refresh.filter(|_| self.tone != LineTone::Busy) {
            Some(handler) => refresh.on_click(handler),
            None => refresh.disabled(true),
        };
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
            .h(scaled(PICKER_HEADER))
            .child(crate::Divider::horizontal())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .items_center()
                    .gap(space::S2)
                    .pl(content_side())
                    .pr(space::S2)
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
                                    .truncate()
                                    .text_ui(if quiet { TypeSize::Caption } else { TypeSize::Small })
                                    .text_color(if quiet { c.text_muted } else { c.text })
                                    .child(self.title),
                            )
                            .children(self.detail.map(|detail| div().debug_selector(selector("detail")).truncate().text_ui(TypeSize::Caption).text_color(c.text_muted).child(detail)))
                            // (A reason can be longer than its line.)
                            .when_some(whole, |d, whole| d.tooltip(move |_, cx| crate::menu::Tooltip::new(whole.clone()).build(cx))),
                    )
                    .children(self.action.map(|(label, handler)| Button::new(part("action"), label).outlined().size(ButtonSize::Row).on_click(handler)))
                    .child(refresh),
            )
    }
}
