//! The first Quit's note (#761): on a Mac whose Kuvo Kuvo Helper runs, quitting the app leaves Kuvo
//! at work (its sessions, bots and wake-ups), and nothing on screen would say so but the menu bar
//! item. So the first time you quit (⌘Q, or closing the window), a card says it, and shows where
//! Kuvo is: Quit goes on, Cancel stays. It shows once on this device, either way, remembered in the
//! app's own settings (`yours`: `~/.kuvo-code/desktop/settings.json`, `quitNoteSeen`).
//!
//! Whether it applies is the box's to say (`kuvo/box/at-work`'s `applies`: a Mac's own box, which
//! Kuvo Helper draws in the menu bar); the app only remembers that you've seen it.

use kuvo_ui::motion::{MotionExt as _, Direction};
use gpui::{AnyElement, App, InteractiveElement, KeyDownEvent, ParentElement, Styled, Window, div, px};
use kuvo_ui::{ActiveTheme, Button, Modal, StyledType, TypeSize, theme::{radius, space}};

const KEEPS_WORKING: &str = "Kuvo keeps working";

/// Quit (⌘Q, its menu): through the window's [`crate::Home`] where it's open (which notes the
/// first Quit first, where it's owed), else at once. Run after the key's dispatch (`cx.defer`):
/// the window it came through is busy until then.
pub fn quit(cx: &mut App) {
    for window in cx.windows() {
        if let Some(handle) = window.downcast::<crate::Home>() {
            if handle.update(cx, |home, window, cx| home.quit(window, cx)).is_ok() {
                return;
            }
        }
        if let Some(handle) = window.downcast::<crate::launch::Launch>() {
            if let Some(home) = handle.read(cx).ok().and_then(|launch| launch.home().cloned()) {
                if handle.update(cx, |_, window, cx| home.update(cx, |home, cx| home.quit(window, cx))).is_ok() {
                    return;
                }
            }
        }
    }
    cx.quit();
}

/// Whether the note was seen on this device (your settings, `yours`).
pub fn seen(cx: &App) -> bool {
    crate::yours::now(cx).quit_note_seen
}

/// Notes it was seen, in your settings' file with the rest of them.
pub fn note_seen(cx: &mut App) {
    crate::yours::change(crate::yours::Change::QuitNoteSeen, cx);
}

/// The card, over the window: where Kuvo is (a strip of the menu bar with its item), what goes on,
/// Cancel (Escape) and Quit (Return).
pub fn card(focus: &gpui::FocusHandle, cancel: impl Fn(&mut Window, &mut App) + Clone + 'static, quit: impl Fn(&mut Window, &mut App) + Clone + 'static, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let (on_cancel, on_quit, on_backdrop) = (cancel.clone(), quit.clone(), cancel.clone());
    let keys = move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| match event.keystroke.key.as_str() {
        "escape" => cancel(window, cx),
        "enter" => quit(window, cx),
        _ => {}
    };
    // A strip of the menu bar, as it looks with Kuvo's item in it.
    let strip = div()
        .flex()
        .items_center()
        .justify_end()
        .gap(space::S3)
        .h(px(26.))
        .px(space::S3)
        .rounded(radius::SMALL)
        .bg(c.sunken)
        .border_1()
        .border_color(c.border)
        .child(
            div()
                .debug_selector(|| "quit-note-item".into())
                .flex()
                .items_center()
                .gap(px(3.))
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .bg(c.selected)
                .child(gpui::img(kuvo_ui::icon::kuvo_mark(cx.theme().appearance)).size(px(16.)).flex_none()),
        )
        .child(div().w(px(46.)).h(px(6.)).rounded(radius::PILL).bg(c.border_strong))
        .child(div().w(px(30.)).h(px(6.)).rounded(radius::PILL).bg(c.border_strong));
    // (The strip sits over the title: where Kuvo is, then what that means.)
    let title = div().flex().flex_col().gap(space::S4).child(strip).child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(KEEPS_WORKING));
    crate::overlay::sheet(
        "quit-note-backdrop",
        div()
            .id("quit-note-motion")
            .occlude()
            .child(
                Modal::new("quit-note", KEEPS_WORKING)
                    .w(px(380.))
                    .track_focus(focus)
                    .on_key_down(keys)
                    .title_element(title)
                    .description("Your sessions, bots and wake-ups go on after you quit. Kuvo is in the menu bar: open it or stop it there.")
                    .button(Button::new("quit-note-cancel", "Cancel").on_click(move |_, window, cx| on_cancel(window, cx)))
                    .button(Button::new("quit-note-quit", "Quit").primary().on_click(move |_, window, cx| on_quit(window, cx))),
            )
            .animate_in(Direction::FromTop, true),
        on_backdrop,
        cx,
    )
}
