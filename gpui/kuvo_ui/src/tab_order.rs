//! Tab and Shift-Tab: on to the next thing the keyboard can use, wherever the keys aren't taken by
//! what has them (a message being written, a terminal).
//!
//! What opens over the rest keeps them to itself: with the keyboard in a menu or a popover
//! ([`crate::anchor::Popover`]), or with a sheet open, they go round what's in it, never to what
//! it covers. Each says so as it's drawn ([`layer`]).

use gpui::{App, ElementId, FocusHandle, Global, KeyDownEvent, WeakFocusHandle, Window, WindowId};

struct Layer {
    window: WindowId,
    focus: WeakFocusHandle,
    covers: bool,
}

/// What's open over the rest, in every window: the one opened last at the end.
#[derive(Default)]
struct Layers(Vec<Layer>);

impl Global for Layers {}

/// What the root of something that opens over the rest tracks (`track_focus`) while it's drawn.
/// `covers`: it covers the window (a sheet), so Tab goes into it from anywhere.
pub fn layer(id: impl Into<ElementId>, covers: bool, window: &mut Window, cx: &mut App) -> FocusHandle {
    let at = window.window_handle().window_id();
    let layer = window.use_keyed_state(id, cx, |_, cx| {
        let focus = cx.focus_handle();
        let layers = &mut cx.default_global::<Layers>().0;
        layers.retain(|layer| layer.focus.upgrade().is_some());
        layers.push(Layer { window: at, focus: focus.downgrade(), covers });
        focus
    });
    layer.read(cx).clone()
}

/// What Tab stays in now.
fn within(window: &Window, cx: &App) -> Option<FocusHandle> {
    let at = window.window_handle().window_id();
    cx.try_global::<Layers>()?.0.iter().rev().filter(|layer| layer.window == at)
        .find_map(|layer| layer.focus.upgrade().filter(|focus| layer.covers || focus.contains_focused(window, cx)))
}

/// Something pressed that has a place of its own (`track_focus`), as a stop for Tab: what's tracked
/// goes by its own word on that, whatever its element says.
pub fn stop(place: &FocusHandle) -> FocusHandle {
    place.clone().tab_index(0).tab_stop(true)
}

/// Tab or Shift-Tab moves the keyboard on. Whether it was one of them.
pub fn moves_focus(event: &KeyDownEvent, window: &mut Window, cx: &mut App) -> bool {
    let keys = event.keystroke.modifiers;
    if event.keystroke.key != "tab" || keys.platform || keys.alt || keys.control || keys.function {
        return false;
    }
    let within = within(window, cx);
    let (from, mut passed) = (window.focused(cx), Vec::new());
    loop {
        if keys.shift { window.focus_prev(cx) } else { window.focus_next(cx) }
        let Some(layer) = &within else { break };
        let at = window.focused(cx);
        if at.as_ref().is_some_and(|at| layer.contains(at, window)) {
            break;
        }
        // (All the way round, with nothing in it to go to: it stays where it was.)
        match at.filter(|at| !passed.contains(at)) {
            Some(at) => passed.push(at),
            None => {
                match &from {
                    Some(from) => window.focus(from, cx),
                    None => window.blur(cx),
                }
                break;
            }
        }
    }
    window.prevent_default();
    cx.stop_propagation();
    true
}
