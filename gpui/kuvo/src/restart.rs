//! Restarting into the version that's ready, pressed in the title bar or in Settings › Updates: what's asked
//! first, where something typed would be gone; and the card that says once that a new version didn't open.
//! (How the app goes and comes back: [`crate::reopen`].)

use gpui::{AnyElement, App, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString, Styled, Window, div, px};
use kuvo_ui::motion::{Direction, MotionExt as _};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, IconName, StyledType, TypeSize, theme::{radius, space}};

use crate::updates::Updates;

/// Whether a newer version waits for this app to restart, and it can.
pub fn waits(cx: &App) -> bool {
    cx.has_global::<crate::reopen::Restarts>() && Updates::get(cx).is_some_and(|updates| updates.read(cx).facts().ready.is_some())
}

/// The title bar's button, while a newer version waits.
pub fn button(cx: &App) -> Option<AnyElement> {
    waits(cx).then(|| {
        let button = Button::new("update", "Restart to Update").icon(IconName::Refresh).size(ButtonSize::Small).on_click(|_, _, cx| crate::home::ask_to_restart(cx));
        div().debug_selector(|| "restart-to-update".into()).flex_none().mr(space::S1).child(button).into_any_element()
    })
}

/// What's said before Restart of what would be gone, each where it's typed.
pub fn loses_words(mut lost: Vec<Option<SharedString>>) -> Option<String> {
    lost.dedup();
    match &lost[..] {
        [] => None,
        [Some(only)] => Some(format!("What you typed in {only} will be lost.")),
        _ => Some("Something you typed isn’t saved and will be lost.".into()),
    }
}

/// "Restart Kuvo?", over the window.
pub fn question(focus: &FocusHandle, words: &str, answer: impl Fn(bool, &mut Window, &mut App) + Clone + 'static, cx: &App) -> AnyElement {
    let (cancel, escape, go, outside) = (answer.clone(), answer.clone(), answer.clone(), answer);
    let card = crate::settings::page::confirm_card(
        crate::settings::page::ConfirmIds { card: "restart-question", cancel: "restart-cancel", go: "restart-go", calm: false },
        focus,
        ("Restart Kuvo?".into(), words.to_owned(), "Restart".into()),
        move |_, window, cx| cancel(false, window, cx),
        move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                escape(false, window, cx);
            }
        },
        move |_, window, cx| go(true, window, cx),
        cx,
    );
    crate::overlay::sheet("restart-backdrop", div().id("restart-sheet").occlude().child(card), move |window, cx| outside(false, window, cx), cx)
}

/// The version that was gone back from, and its sentence, until the card was closed.
pub fn went_back(cx: &App) -> Option<(String, String)> {
    let back = Updates::get(cx)?.read(cx).facts().back.clone()?;
    (crate::yours::now(cx).went_back_seen.as_deref() != Some(back.0.as_str())).then_some(back)
}

/// The card of it, in the main view, beside the side panel. With a conversation it's at the top right, away from the
/// composer, under the conversation's own `bar`; on another page at the bottom right, whose buttons are at its top.
pub fn back_card(words: String, version: String, bar: Option<gpui::Pixels>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let close = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| crate::yours::change(crate::yours::Change::WentBackSeen(version.clone()), cx);
    let card = div()
        .id("went-back")
        .debug_selector(|| "went-back".into())
        .occlude()
        .w(px(320.))
        .flex()
        .items_start()
        .justify_between()
        .gap(space::S2)
        .pl(space::S4)
        .pr(space::S2)
        .py(space::S2)
        .rounded(radius::CARD)
        .bg(c.elevated)
        .border_1()
        .border_color(c.border)
        .shadow(cx.theme().elevated_shadow())
        .child(div().min_w_0().py(space::S1).text_ui(TypeSize::Small).text_color(c.text).child(words))
        .child(Button::icon_only("went-back-close", IconName::Close, "Close").size(ButtonSize::Small).on_click(close))
        .animate_in(if bar.is_some() { Direction::FromTop } else { Direction::FromBottom }, true);
    let at = div().absolute().right(space::S4);
    match bar {
        Some(bar) => at.top(bar + space::S3),
        None => at.bottom(space::S4),
    }
    .child(card)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::loses_words;

    #[test]
    fn what_would_be_lost_is_named_where_its_one_place() {
        let new_item = || Some("New Item".into());
        assert_eq!(loses_words(vec![]), None);
        assert_eq!(loses_words(vec![new_item(), new_item()]).as_deref(), Some("What you typed in New Item will be lost."));
        let unnamed = Some("Something you typed isn’t saved and will be lost.".to_owned());
        assert_eq!(loses_words(vec![None]), unnamed);
        assert_eq!(loses_words(vec![new_item(), None]), unnamed);
    }
}
