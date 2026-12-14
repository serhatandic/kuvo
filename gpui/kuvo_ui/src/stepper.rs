//! A stepper: a small whole number picked with − and +, between a least and a most (how many of
//! something to buy). Its frame is a field's; − is off at the least and + at the most, each saying
//! why under the pointer.

use std::rc::Rc;

use gpui::{App, ElementId, InteractiveElement as _, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div, prelude::FluentBuilder as _, px};

use crate::{
    ActiveTheme as _, IconName, StyledType as _, TypeSize,
    button::{Button, ButtonSize},
    theme::{radius, space},
};

type OnChange = Rc<dyn Fn(u32, &mut Window, &mut App)>;

/// A whole number between `least` and `most`, changed one at a time.
#[derive(IntoElement)]
pub struct Stepper {
    id: ElementId,
    value: u32,
    least: u32,
    most: u32,
    /// What's counted, for − and +'s labels ("Fewer computers", "More computers").
    counted: SharedString,
    /// Why + is off at the most ("An account has up to 10").
    at_most: Option<SharedString>,
    on_change: Option<OnChange>,
    large: bool,
}

impl Stepper {
    pub fn new(id: impl Into<ElementId>, value: u32, least: u32, most: u32) -> Self {
        let least = least.min(most);
        Self { id: id.into(), value: value.clamp(least, most), least, most, counted: "".into(), at_most: None, on_change: None, large: false }
    }

    /// What's counted, said in − and +'s labels: "computers".
    pub fn counted(mut self, counted: impl Into<SharedString>) -> Self {
        self.counted = counted.into();
        self
    }

    /// Why there can't be more, said on + once it's off.
    pub fn at_most(mut self, why: impl Into<SharedString>) -> Self {
        self.at_most = Some(why.into());
        self
    }

    /// As tall as a large button, to sit beside one (a plan's count beside its buy button).
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(u32, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Stepper {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let id = self.id.to_string();
        let (value, least, most, large) = (self.value, self.least, self.most, self.large);
        let side = |which: &str, icon: IconName, label: String, to: Option<u32>, why: Option<SharedString>| {
            let on_change = self.on_change.clone();
            let button = Button::icon_only(SharedString::from(format!("{id}-{which}")), icon, label).ghost().size(if large { ButtonSize::Row } else { ButtonSize::Small }).disabled(to.is_none());
            let button = match why.filter(|_| to.is_none()) {
                Some(why) => button.tooltip(why),
                None => button,
            };
            match (to, on_change) {
                (Some(to), Some(on_change)) => button.on_click(move |_, window, cx| on_change(to, window, cx)),
                _ => button,
            }
        };
        let counted = if self.counted.is_empty() { String::new() } else { format!(" {}", self.counted) };
        let selector = id.clone();
        div()
            .debug_selector(move || selector.to_string())
            .flex()
            .flex_none()
            .items_center()
            .h(if self.large { ButtonSize::Large.height() } else { ButtonSize::Medium.height() })
            .px(if self.large { space::S1 } else { space::S0_5 })
            .rounded(radius::NAV)
            .bg(c.card)
            .border_1()
            .border_color(c.border_strong)
            .child(side("fewer", IconName::Minus, format!("Fewer{counted}"), (value > least).then(|| value - 1), None))
            .child(
                div()
                    .debug_selector({
                        let id = id.clone();
                        move || format!("{id}-value")
                    })
                    .min_w(px(28.))
                    .flex()
                    .justify_center()
                    .text_ui(TypeSize::Body)
                    .medium()
                    .text_color(c.text)
                    .child(value.to_string()),
            )
            .child(side("more", IconName::Plus, format!("More{counted}"), (value < most).then(|| value + 1), self.at_most.clone()))
            .when(least == most, |d| d.opacity(0.5))
    }
}
