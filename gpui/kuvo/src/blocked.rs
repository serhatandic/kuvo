//! What the window shows while the computer it shows can't be used: its Kuvo is older than this app
//! (held by the update gate), or can't be reached. Before the window has anything to show (its
//! first start), one view in its middle (`render`). Once it has, an area that can't be read is its
//! title and one quiet line, with what moves it on (`quiet`); one already read keeps its rows. Every
//! COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
//! fact is the box's or the gate's: this only draws it (the words of an older computer's update are
//! the box's that brings it up, `Workspace::held_update`).

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div, px};
use kuvo_ui::{
    ActiveTheme, Empty, IconName, StyledType, TypeSize,
    button::Button,
    theme::space,
};

use crate::workspace::Workspace;

/// What the view's main button does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockedDo {
    /// Update Now, as the title bar's update chip offers it (asked first where the box says to).
    Update,
    /// Reach the computer's box again.
    TryAgain,
}

/// The computer the window shows can't be used now: why, and what can be done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    /// Older (`held`) or not reached (`unreached`): the view's selector.
    pub kind: &'static str,
    pub title: String,
    pub detail: String,
    /// Under way now (its update, or reaching it): a spinner, and no button.
    pub busy: bool,
    /// It failed, or has waited long: drawn with a warning.
    pub attention: bool,
    /// Its button's words and what it does (none: nothing can be done from here).
    pub action: Option<(String, BlockedDo)>,
    /// Another of your computers that works, by its key and name.
    pub switch_to: Option<(String, String)>,
    /// Why what was asked last didn't go, in the box's words.
    pub error: Option<String>,
}

/// The view, in the main area's middle.
pub fn render(blocked: &Blocked, cx: &mut Context<Workspace>) -> AnyElement {
    let kind = blocked.kind;
    let mut view = Empty::new(SharedString::from(format!("blocked-{kind}")), blocked.title.clone())
        .then(blocked.detail.clone())
        .icon(if blocked.attention || kind == "held" { IconName::Warning } else { IconName::Info })
        .busy(blocked.busy)
        .warning(blocked.attention)
        .whole();
    if let Some(error) = blocked.error.clone() {
        view = view.note(kuvo_ui::Notice::said("blocked-error", kuvo_ui::Tone::Warning, error));
    }
    if let Some((key, name)) = blocked.switch_to.clone() {
        view = view.action(Button::new("blocked-switch", format!("Switch to {name}")).on_click(cx.listener(move |this, _, _, cx| this.switch_to(&key, cx))));
    }
    if let Some((label, does)) = blocked.action.clone() {
        view = view.action(Button::new("blocked-action", label).primary().on_click(cx.listener(move |this, _, window, cx| match does {
            BlockedDo::Update => this.blocked_update(cx),
            BlockedDo::TryAgain => this.reach_again(window, cx),
        })));
    }
    view.into_any_element()
}

/// The words for a computer that can't be reached, where the box says nothing more: what to do.
pub(crate) fn unreached_words(name: &str) -> (String, String) {
    (format!("Can’t reach {name}"), "Make sure it’s on and connected, then Try Again.".to_owned())
}

/// An area that can't be read now, as the loading rule draws it: its title and one quiet line
/// saying why, with the one thing that moves it on beside it (Update Now, as the title bar's chip
/// offers it). Never a page of its own in the middle.
pub fn quiet(blocked: &Blocked, title: SharedString, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let kind = blocked.kind;
    let title_line = if blocked.title.ends_with(['.', '…']) { blocked.title.clone() } else { format!("{}.", blocked.title) };
    let line = if blocked.detail.is_empty() { title_line.clone() } else { format!("{title_line} {}", blocked.detail) };
    // Not reached: it couldn't be read, with Try Again (turning, with the box's words, while it
    // reaches it again). Older: it can't be used from here, with what moves it on beside it.
    let state: AnyElement = if kind == "unreached" {
        let (label, words) = match &blocked.action {
            Some((label, _)) => (label.clone(), line),
            None => ("Try Again".to_owned(), title_line),
        };
        kuvo_ui::CouldntLoad::new("area-quiet-line", words)
            .line()
            .on_retry(cx.listener(|this, _, window, cx| this.reach_again(window, cx)))
            .retry_label(label)
            .retrying(blocked.busy)
            .retrying_words(if blocked.busy { blocked.detail.clone() } else { String::new() })
            .into_any_element()
    } else {
        let action = blocked.action.clone().filter(|_| !blocked.busy).map(|(label, does)| {
            div().debug_selector(|| "blocked-action".into()).child(Button::new("blocked-action", label).ghost().size(kuvo_ui::ButtonSize::Small).on_click(cx.listener(move |this, _, window, cx| match does {
                BlockedDo::Update => this.blocked_update(cx),
                BlockedDo::TryAgain => this.reach_again(window, cx),
            })))
        });
        let mut empty = Empty::new("area-quiet-line", line).line();
        if let Some(action) = action {
            empty = empty.action(action);
        }
        empty.into_any_element()
    };
    div()
        .debug_selector(move || format!("blocked-{kind}"))
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .px(space::S8)
        .child(
            div()
                .w_full()
                .max_w(px(crate::entries::COLUMN))
                .flex()
                .flex_col()
                .child(div().debug_selector(|| "area-quiet-title".into()).pt(space::S8).text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
                .child(state)
                .children(blocked.error.clone().map(|error| div().pt(space::S2).child(kuvo_ui::Notice::said("blocked-error", kuvo_ui::Tone::Warning, error)))),
        )
        .into_any_element()
}
