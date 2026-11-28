//! Quiet status views for a computer that is still joining or finishing its update.
//!
//! Nothing full-screen, no alarm colours: one muted line (in the row or tucked as a slim inline
//! notice underneath) with a quiet Try Again button when waiting. Clears by itself once done.

use gpui::{AnyElement, App, ClickEvent, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled, Window, div, px};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    small::spinner,
    theme::{radius, space},
};

/// Draft layout variants for a computer waiting to finish updating or joining.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum JoiningStyle {
    /// Option A: normal computer row with a muted second line and a small Try Again button at right.
    InRow,
    /// Option B: normal computer row with a slim inline notice tucked right underneath.
    InlineNotice,
}

/// Which stage of waiting to finish updating the computer is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum FinishingState {
    /// Just started finishing the update / joining.
    Started,
    /// Waiting for a while with a plain-language reason; offers Try Again.
    Waiting,
    /// Right after the user clicked Try Again.
    Retrying,
}

/// State reported by the box for a computer still joining or finishing its update.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct FinishingUpdate {
    pub state: FinishingState,
    pub reason: Option<String>,
}

impl FinishingUpdate {
    /// Plain-language line for this state.
    pub fn words(&self) -> String {
        match self.state {
            FinishingState::Started | FinishingState::Retrying => "Finishing the update…".into(),
            FinishingState::Waiting => self
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .unwrap_or("Waiting to finish updating…")
                .to_owned(),
        }
    }

    /// Short muted line for the Computers sidebar row.
    #[allow(dead_code)]
    pub fn sidebar_words(&self) -> &'static str {
        match self.state {
            FinishingState::Started => "Finishing the update…",
            FinishingState::Waiting => "Waiting to finish…",
            FinishingState::Retrying => "Trying again…",
        }
    }
}

/// One quiet muted line: subtle spinner while actively finishing or retrying, muted clock while
/// waiting, and plain words. No alarm colours.
#[allow(dead_code)]
pub fn status_line(id: &str, info: &FinishingUpdate, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let mark: AnyElement = match info.state {
        FinishingState::Started | FinishingState::Retrying => {
            spinner(SharedString::from(format!("joining-spin-{id}")), IconSize::XSmall, c.text_muted).into_any_element()
        }
        FinishingState::Waiting => Icon::new(IconName::Clock).size(IconSize::XSmall).color(c.icon).into_any_element(),
    };
    let selector = format!("joining-line-{id}");
    div()
        .debug_selector(move || selector)
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(space::S1_5)
        .text_ui(TypeSize::Small)
        .text_color(c.text_muted)
        .child(div().w(px(12.)).flex_none().flex().items_center().justify_center().child(mark))
        .child(div().flex_1().min_w_0().truncate().child(info.words()))
        .into_any_element()
}

/// Small quiet secondary Try Again button (hidden when just started, disabled right after
/// Try Again while the row's status line shows progress). Stops mouse-down propagation so pressing
/// it does not open the computer's page.
#[allow(dead_code)]
pub fn retry_button(
    id: &str,
    info: &FinishingUpdate,
    on_retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    let (label, retrying) = match info.state {
        FinishingState::Started => return None,
        FinishingState::Waiting => ("Try Again", false),
        FinishingState::Retrying => ("Trying again…", true),
    };
    let selector = format!("joining-retry-{id}");
    let button = Button::new(SharedString::from(selector.clone()), label).size(ButtonSize::Small);
    let button = if retrying {
        button.disabled(true)
    } else {
        button.on_click(on_retry)
    };
    Some(
        div()
            .debug_selector(move || selector)
            .flex_none()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(button)
            .into_any_element(),
    )
}

/// Option B: a slim, calm inline notice tucked directly beneath its computer row inside the card,
/// indented to align with the computer's name column.
#[allow(dead_code)]
pub fn inline_notice(id: &str, info: &FinishingUpdate, button: Option<AnyElement>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let selector = format!("joining-notice-{id}");
    div()
        .debug_selector(move || selector)
        .w_full()
        // Align left edge with the computer name (20px card padding + 32px tile + 12px gap = 64px).
        .pl(px(64.))
        .pr(space::S5)
        .pb(space::S3)
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(space::S3)
                .px(space::S3)
                .py(space::S1_5)
                .rounded(radius::NAV)
                .bg(c.sunken)
                .border_1()
                .border_color(c.border)
                .child(div().flex_1().min_w_0().child(status_line(id, info, cx)))
                .children(button),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finishing_words_reflect_each_state_in_plain_language() {
        let started = FinishingUpdate { state: FinishingState::Started, reason: None };
        assert_eq!(started.words(), "Finishing the update…");
        assert!(retry_button("mac", &started, |_, _, _| {}).is_none());

        let waiting = FinishingUpdate {
            state: FinishingState::Waiting,
            reason: Some("lokum is busy, trying again in 4 minutes".into()),
        };
        assert_eq!(waiting.words(), "lokum is busy, trying again in 4 minutes");
        assert!(retry_button("lokum", &waiting, |_, _, _| {}).is_some());

        let waiting_default = FinishingUpdate { state: FinishingState::Waiting, reason: Some("   ".into()) };
        assert_eq!(waiting_default.words(), "Waiting to finish updating…");

        let retrying = FinishingUpdate {
            state: FinishingState::Retrying,
            reason: Some("lokum is busy, trying again in 4 minutes".into()),
        };
        assert_eq!(retrying.words(), "Finishing the update…");
        assert!(retry_button("lokum", &retrying, |_, _, _| {}).is_some());
    }
}
