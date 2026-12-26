//! Restarting into the version that's ready, pressed in the title bar or in Settings › Updates: what's asked
//! first, where something typed would be gone; and the card that says once that a new version didn't open.
//! (How the app goes and comes back: [`crate::reopen`].)

use kuvo_ui::Raised as _;
use gpui::{AnyElement, App, ClickEvent, FocusHandle, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use kuvo_ui::motion::{Direction, MotionExt as _};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, CouldntLoad, IconName, StyledType, TypeSize, theme::space};

use std::rc::Rc;

use crate::updates::Updates;

/// Whether a newer version waits for this app to restart, and it can.
pub fn waits(cx: &App) -> bool {
    cx.has_global::<crate::reopen::Restarts>() && Updates::get(cx).is_some_and(|updates| updates.read(cx).facts().ready.is_some())
}

/// The title bar's button, while a newer version waits.
pub fn button(cx: &App) -> Option<AnyElement> {
    waits(cx).then(|| {
        let button = Button::new("update", "Restart to Update").outlined().icon(IconName::Refresh).size(ButtonSize::Small).on_click(|_, _, cx| crate::home::ask_to_restart(cx));
        div().debug_selector(|| "restart-to-update".into()).flex_none().mr(space::S1).child(button).into_any_element()
    })
}

/// What can be done about something that couldn't be read, for `why`: read it again, or, where only
/// a newer app can read it, restart into the one that's ready.
pub fn or_retry(failed: CouldntLoad, why: &str, retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> CouldntLoad {
    let failed = failed.then(why.to_owned());
    if why != kuvo_box::error::UNREADABLE {
        return failed.on_retry(retry);
    }
    if !waits(cx) {
        return failed;
    }
    let restart = Button::new("restart-to-read", "Restart to Update").size(ButtonSize::Small).on_click(|_, _, cx| crate::home::ask_to_restart(cx));
    failed.action(div().debug_selector(|| "restart-to-read".into()).child(restart))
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
    let (cancel, go, outside) = (answer.clone(), answer.clone(), answer);
    let card = kuvo_ui::ConfirmDialog::new("restart-question", "Restart Kuvo?", "Restart")
        .message(words.to_owned())
        .button_ids("restart-cancel", "restart-go")
        .track_focus(focus)
        .on_cancel(move |window, cx| cancel(false, window, cx))
        .on_confirm(move |window, cx| go(true, window, cx));
    crate::overlay::sheet("restart-backdrop", div().id("restart-sheet").occlude().child(card), move |window, cx| outside(false, window, cx), cx)
}

/// The version that was gone back from, and its sentence, until the card was closed.
pub fn went_back(cx: &App) -> Option<(String, String)> {
    let back = Updates::get(cx)?.read(cx).facts().back.clone()?;
    (crate::yours::now(cx).went_back_seen.as_deref() != Some(back.0.as_str())).then_some(back)
}

/// What the card over the main view says of the app's update, where there's something to read: the version that
/// didn't open, or what kept one from being put in place as the app restarted. And what closes it.
fn said(cx: &App) -> Option<(&'static str, String, Close)> {
    if let Some((version, words)) = went_back(cx) {
        return Some(("went-back", words, Rc::new(move |cx| crate::yours::change(crate::yours::Change::WentBackSeen(version.clone()), cx))));
    }
    let updates = Updates::get(cx)?;
    let held = updates.read(cx).held()?.clone();
    Some(("update-held", held, Rc::new(move |cx| updates.update(cx, |updates, cx| updates.close_held(cx)))))
}

type Close = Rc<dyn Fn(&mut App)>;

/// The card of it, in the main view, beside the side panel. Over a `composer` it's at the top right, away
/// from it; on another page at the bottom right, whose buttons are at its top.
pub fn card(composer: bool, cx: &App) -> Option<AnyElement> {
    let (id, words, closes) = said(cx)?;
    let c = cx.theme().colors.clone();
    let close = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| closes(cx);
    let card = div()
        .id(id)
        .debug_selector(move || id.into())
        .occlude()
        .w(px(320.))
        .flex()
        .items_start()
        .justify_between()
        .gap(space::S2)
        .popover_content(cx)
        .child(div().min_w_0().py(space::S1).text_ui(TypeSize::Small).text_color(c.text).child(words))
        .child(Button::icon_only(SharedString::from(format!("{id}-close")), IconName::Close, "Close").size(ButtonSize::Small).on_click(close))
        .animate_in(if composer { Direction::FromTop } else { Direction::FromBottom }, true);
    let at = div().absolute().right(space::S4);
    let at = if composer { at.top(space::S3) } else { at.bottom(space::S4) };
    Some(at.child(card).into_any_element())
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
