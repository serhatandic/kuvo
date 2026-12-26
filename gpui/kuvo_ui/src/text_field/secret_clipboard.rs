//! A copy outlives the field that made it. Keep one timer per app and remember
//! ownership, so there's no second copy of the secret and a later copy survives.
use gpui::{App, ClipboardItem, Global, Task};
use std::time::Duration;

struct Expiry {
    _timer: Task<()>,
    _quit: gpui::Subscription,
    clear: Option<Clear>,
}
impl Global for Expiry {}

type Clear = Box<dyn FnOnce(&mut App)>;

fn expire(cx: &mut App) {
    if let Some(clear) = cx.global_mut::<Expiry>().clear.take() {
        clear(cx);
    }
}

pub(super) fn write(text: &str, cx: &mut App) -> bool {
    let clear = if cx.is_test() { Some(local(text, cx)) } else { publish(text, cx) };
    let Some(clear) = clear else { return false };
    let minute = cx.background_executor().timer(Duration::from_secs(60));
    let task = cx.spawn(async move |cx| {
        minute.await;
        cx.update(expire);
    });
    let quit = cx.on_app_quit(|cx| {
        expire(cx);
        std::future::ready(())
    });
    cx.set_global(Expiry { _timer: task, _quit: quit, clear: Some(clear) });
    true
}

// GPUI keeps metadata on a Wayland selection it owns, and in its test clipboard.
// A compositor with no X bridge may have no protocol for a history hint.
fn local(text: &str, cx: &mut App) -> Clear {
    const MARK: &str = "org.kuvo.private";
    cx.write_to_clipboard(ClipboardItem::new_string_with_metadata(text.to_owned(), MARK.into()));
    Box::new(|cx| {
        if cx.read_from_clipboard().is_some_and(|item| item.metadata().map(String::as_str) == Some(MARK)) {
            cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        }
    })
}

#[cfg(target_os = "macos")]
fn publish(text: &str, _: &mut App) -> Option<Clear> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions};
    use objc2_foundation::{NSString, ns_string};

    let board = NSPasteboard::generalPasteboard();
    let change = board.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    if !board.setString_forType(ns_string!(""), ns_string!("org.nspasteboard.ConcealedType"))
        || !board.setString_forType(&NSString::from_str(text), ns_string!("public.utf8-plain-text"))
    {
        return None;
    }
    Some(Box::new(move |_| {
        if board.changeCount() == change {
            board.clearContents();
        }
    }))
}

#[cfg(windows)]
fn publish(text: &str, _: &mut App) -> Option<Clear> {
    use clipboard_win::{Clipboard, options::NoClear, raw};

    // SAFETY: the active window belongs to this UI thread and is used synchronously.
    let window = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow() };
    if window.is_null() { return None; }
    let _guard = Clipboard::new_attempts_for(window, 5).ok()?;
    let private = raw::register_format("ExcludeClipboardContentFromMonitorProcessing")?;
    raw::empty().ok()?;
    raw::set_without_clear(private.get(), &0u32.to_ne_bytes()).ok()?;
    raw::set_string_with(text, NoClear).ok()?;
    let change = raw::seq_num()?;
    Some(Box::new(move |_| {
        if let Ok(_guard) = Clipboard::new_attempts(5)
            && raw::seq_num() == Some(change)
        {
            let _ = raw::empty();
        }
    }))
}

#[cfg(target_os = "linux")]
fn publish(text: &str, cx: &mut App) -> Option<Clear> {
    use arboard::{Clipboard, SetExtLinux as _};

    // This is the app's only arboard owner. For an excluded selection its X11 Drop
    // checks ownership and clears before destroying the window. An explicit clear()
    // would unconditionally remove a later copy made by a different application.
    let Ok(mut owner) = Clipboard::new() else { return Some(local(text, cx)) };
    owner.set().exclude_from_history().text(text).ok()?;
    Some(Box::new(move |_| drop(owner)))
}
