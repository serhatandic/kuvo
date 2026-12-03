//! What holds the window until it's answered (a sheet, a confirm, What's New, Quick Search, the
//! first Quit's note) draws over the whole window, wherever in the app it's made: one dimmed
//! backdrop the size of the window as each frame is drawn, so it still fills the window, and its
//! card is still centred in it, after the window is resized, maximized, made full screen or moved
//! to another display.
//!
//! The window can still be moved while one is open: the backdrop's strip over the title bar drags
//! it, and a double click there zooms it, as the bar does. On Windows the window's own minimize,
//! maximize and close stay in reach there too.

use gpui::{
    AnyElement, App, Bounds, Div, Element, ElementId, GlobalElementId, Hsla, InspectorElementId, InteractiveElement as _, IntoElement, Keystroke, LayoutId,
    MouseButton, ParentElement as _, Pixels, Position, Stateful, Style, Styled as _, Window, deferred, div, point, px,
};
use kuvo_ui::ActiveTheme as _;

/// What's under one is dimmed by.
pub fn dim(cx: &App) -> Hsla {
    cx.theme().colors.scrim
}

/// The backdrop: dimmed, taking every press, the size of the window. Lay its card out in it
/// (centred, or from its top), then put it over the window with [`over_window`]. The card takes
/// its own presses (`occlude`): where it reaches over the title bar, the strip there would move
/// the window instead.
///
/// A press on the dimmed part itself (not the card) dismisses what's over it as Escape does
/// (#5475): each sheet already answers Escape as its Cancel does, so every one closes the same
/// way, keeping or dropping what's typed as its Cancel does.
pub fn backdrop(id: &'static str, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .size_full()
        .bg(dim(cx))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            if let Ok(escape) = Keystroke::parse("escape") {
                window.dispatch_keystroke(escape, cx);
            }
        })
        .child(title_strip())
}

/// `backdrop` over the whole window, from wherever it's made. They all draw at one priority, so
/// one made later in the window (the window's own over a page's, the Quit note over the window)
/// draws over one made earlier, and a popover opened from one (drawn after them, at 1) over it.
pub(crate) fn over_window(backdrop: impl IntoElement) -> AnyElement {
    deferred(WindowSized { child: backdrop.into_any_element() }).into_any_element()
}

/// A sheet's backdrop with its card (which takes its own presses) centred, over the whole window.
pub fn sheet(id: &'static str, card: impl IntoElement, cx: &App) -> AnyElement {
    over_window(backdrop(id, cx).flex().items_center().justify_center().p(kuvo_ui::theme::space::S6).child(card))
}

/// The strip over the title bar: it moves the window (its own presses, never the backdrop's).
fn title_strip() -> AnyElement {
    let strip = div()
        .id("overlay-title-bar")
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(crate::title_bar::HEIGHT))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    crate::chrome::mover(strip).flex().justify_end().children(crate::chrome::window_buttons(crate::title_bar::HEIGHT)).into_any_element()
}

/// Its child at the window's top left, the window's size as this frame is laid out: never a size
/// or a place kept from when it opened.
struct WindowSized {
    child: AnyElement,
}

impl Element for WindowSized {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let child = self.child.request_layout(window, cx);
        let size = window.viewport_size();
        let mut style = Style { position: Position::Absolute, ..Style::default() };
        style.size.width = size.width.into();
        style.size.height = size.height.into();
        (window.request_layout(style, [child], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        // (Laid out where it was made; drawn from the window's top left.)
        window.with_element_offset(point(-bounds.origin.x, -bounds.origin.y), |window| self.child.prepaint(window, cx));
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        self.child.paint(window, cx);
    }
}
