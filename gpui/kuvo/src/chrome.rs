//! The title bar's window operations. The desktop chooses the Linux button
//! order and owns the frame entirely when it supplies server decorations.

use gpui::{
    AnyElement, App, Div, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, RenderOnce, Stateful, Styled as _, Window,
    WindowButton, WindowButtonLayout, div, px,
};
use kuvo_ui::caption;

#[derive(Clone, Copy)]
pub enum Frame {
    Mac,
    Windows { maximized: bool },
    Linux { layout: WindowButtonLayout, maximized: bool },
    System,
}

#[cfg(feature = "stand-in")]
impl gpui::Global for Frame {}

impl Frame {
    pub fn current(window: &Window, cx: &App) -> Self {
        #[cfg(feature = "stand-in")]
        if let Some(frame) = cx.try_global::<Self>() {
            return *frame;
        }
        if cfg!(target_os = "macos") {
            return Self::Mac;
        }
        if window.is_fullscreen() {
            return Self::System;
        }
        let maximized = window.is_maximized();
        if cfg!(windows) {
            return Self::Windows { maximized };
        }
        if let gpui::Decorations::Client { .. } = window.window_decorations()
            && let Some(mut layout) = cx.button_layout()
        {
            let controls = window.window_controls();
            for slot in layout.left.iter_mut().chain(&mut layout.right) {
                if matches!(slot, Some(WindowButton::Minimize)) && (!controls.minimize || !window.is_minimizable())
                    || matches!(slot, Some(WindowButton::Maximize)) && (!controls.maximize || !window.is_resizable())
                {
                    *slot = None;
                }
            }
            return Self::Linux { layout, maximized };
        }
        Self::System
    }

    pub fn left(self, cx: &App) -> Option<AnyElement> {
        let Self::Linux { layout, maximized } = self else { return None };
        caption::linux(&layout.left.into_iter().flatten().collect::<Vec<_>>(), maximized, cx)
    }

    pub fn right(self, height: f32, cx: &App) -> Option<AnyElement> {
        match self {
            Self::Windows { maximized } => Some(caption::windows(px(height), maximized, cx)),
            Self::Linux { layout, maximized } => caption::linux(&layout.right.into_iter().flatten().collect::<Vec<_>>(), maximized, cx),
            _ => None,
        }
    }
}

/// GPUI maps Drag to the Windows caption, including double-click and snapping.
#[derive(IntoElement)]
pub struct Mover(pub Stateful<Div>);

impl RenderOnce for Mover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let strip = self.0;
        if cfg!(windows) {
            return strip.window_control_area(gpui::WindowControlArea::Drag);
        }
        if cfg!(target_os = "macos") {
            return strip.on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 1 {
                    window.start_window_move();
                } else if event.click_count == 2 {
                    window.titlebar_double_click();
                }
            });
        }
        // Let a second click reach us before handing a drag to the compositor.
        let pressed = window.use_state(cx, |_, _| std::rc::Rc::new(std::cell::Cell::new(false))).read(cx).clone();
        let outside = pressed.clone();
        let down = pressed.clone();
        let up = pressed.clone();
        strip
            .on_mouse_down(MouseButton::Left, move |event, window, _| {
                down.set(event.click_count == 1);
                if event.click_count == 2 && window.is_resizable() && window.window_controls().maximize {
                    window.zoom_window();
                }
            })
            .on_mouse_down_out(move |_, _, _| outside.set(false))
            .on_mouse_up(MouseButton::Left, move |_, _, _| up.set(false))
            .on_mouse_move(move |event, window, _| {
                if pressed.replace(false) && event.pressed_button == Some(MouseButton::Left) {
                    window.start_window_move();
                }
            })
    }
}

/// Exclude interactive children from the native caption.
pub fn control(child: impl IntoElement) -> AnyElement {
    if cfg!(windows) { div().flex_none().occlude().child(child).into_any_element() } else { child.into_any_element() }
}

pub fn plain_bar(id: &'static str, height: f32) -> Mover {
    bar(id, height, true)
}

/// The same, with the app's menu or without: where another bar under it has that.
pub fn bar(id: &'static str, height: f32, menu: bool) -> Mover {
    let bar = div().id(id).h(px(height)).flex_none();
    Mover(if cfg!(target_os = "macos") { bar } else { bar.flex().items_center().child(PlainControls { height, menu }) })
}

#[derive(IntoElement)]
pub struct PlainControls {
    pub height: f32,
    pub menu: bool,
}

impl RenderOnce for PlainControls {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let frame = Frame::current(window, cx);
        div()
            .flex()
            .w_full()
            .items_center()
            .children(frame.left(cx))
            .children(self.menu.then(menu_button))
            .child(div().flex_1())
            .children(frame.right(self.height, cx))
    }
}

/// The room a button of the bar's start takes on Windows and Linux.
pub(crate) const SLOT: gpui::Pixels = px(46.);

pub fn menu_button() -> AnyElement {
    div().flex_none().w(SLOT).flex().items_center().justify_center().child(control(menu::MenuButton)).into_any_element()
}

mod menu {
    use std::{cell::Cell, rc::Rc};

    use gpui::{
        App, AppContext as _, DispatchPhase, Entity, InteractiveElement as _, IntoElement, MouseDownEvent, MouseMoveEvent, ParentElement as _,
        RenderOnce, ScrollEvent, Styled as _, Window, div,
    };
    use kuvo_ui::menu::{Menu, MenuEntry, MenuItem, PopoverMenu, PopoverMenuHandle};

    /// Whether the Alt being held did something else: switched windows (Alt+Tab and Alt+Esc go to
    /// the system, so no other key is seen) or was held for a click. Letting it go then isn't an
    /// Alt pressed alone.
    #[derive(Clone, Default)]
    struct AltAlone {
        used: Rc<Cell<bool>>,
    }

    impl AltAlone {
        /// A key came, or a lone Alt was let go: whether it stands alone. Ends that use of Alt.
        fn key(&self, key: &str) -> bool {
            let used = self.used.replace(false);
            key != "alt" || !used
        }

        /// The window was left or came back. An Alt still down as it comes back is the switcher's;
        /// one let go meanwhile was reported before this.
        fn activation(&self, active: bool, alt: bool) {
            self.used.set(!active || alt);
        }

        /// Follows the whole window's mouse for the next frame.
        fn follow_mouse(&self, window: &mut Window) {
            let clicked = self.used.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
                if phase == DispatchPhase::Capture && event.modifiers.alt {
                    clicked.set(true);
                }
            });
            let scrolled = self.used.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, _, _| {
                if phase == DispatchPhase::Capture && event.modifiers.alt {
                    scrolled.set(true);
                }
            });
            // (An Alt let go with another modifier isn't reported as a key.)
            let moved = self.used.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                if phase == DispatchPhase::Capture && !event.modifiers.alt && window.is_window_active() {
                    moved.set(false);
                }
            });
        }
    }

    #[derive(IntoElement)]
    pub(super) struct MenuButton;

    impl RenderOnce for MenuButton {
        fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
            // Keep the shortcut listener only while this window has the trigger.
            // GPUI delivers a bare Alt on release, after ruling out another key.
            let state = window.use_state(cx, |window, cx| {
                let handle = PopoverMenuHandle::default();
                let toggle = handle.clone();
                let id = window.window_handle().window_id();
                let alt = AltAlone::default();
                let held = alt.clone();
                let keys = cx.intercept_keystrokes(move |event, window, cx| {
                    if window.window_handle().window_id() != id {
                        return;
                    }
                    let key = &event.keystroke;
                    let alone = held.key(&key.key);
                    if alone && !key.modifiers.modified() && matches!(key.key.as_str(), "alt" | "f10") {
                        if toggle.is_open() {
                            toggle.close(window, cx);
                        } else {
                            let menu = build(window, cx);
                            menu.update(cx, |menu, cx| menu.highlight_first(cx));
                            toggle.open(menu, window, cx);
                        }
                        cx.stop_propagation();
                    }
                });
                let left = alt.clone();
                let activation = cx.observe_window_activation(window, move |_, window, _| {
                    left.activation(window.is_window_active(), window.modifiers().alt);
                });
                (handle, alt, keys, activation)
            });
            let alt = state.read(cx).1.clone();
            let handle = state.read(cx).0.clone();
            let button = kuvo_ui::caption::menu_button(handle.is_open(), cx);
            div()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(gpui::canvas(|_, _, _| (), move |_, _, window, _| alt.follow_mouse(window)).absolute().size_0())
                .child(PopoverMenu::button("app-menu-popover", button, build).with_handle(handle))
        }
    }

    fn build(window: &mut Window, cx: &mut App) -> Entity<Menu> {
        let items = entries(crate::app_menu::title_bar_items(window, cx), window, cx);
        cx.new(|cx| {
            let mut menu = Menu::new(cx).width(kuvo_ui::theme::caption::MENU_WIDTH);
            menu.set_items(items, cx);
            menu
        })
    }

    fn entries(items: Vec<gpui::MenuItem>, window: &Window, cx: &mut App) -> Vec<MenuItem> {
        items
            .into_iter()
            .filter_map(|item| {
                Some(match item {
                    gpui::MenuItem::Separator => MenuItem::Separator,
                    gpui::MenuItem::SystemMenu(_) => return None,
                    gpui::MenuItem::Submenu(menu) => MenuItem::Entry(MenuEntry::new(menu.name).submenu(entries(menu.items, window, cx))),
                    gpui::MenuItem::Action { name, action, disabled, .. } => {
                        let enabled = window.is_action_available(action.as_ref(), cx) || cx.is_action_available(action.as_ref());
                        let mut entry = MenuEntry::new(name).disabled(disabled || !enabled);
                        // The primary shortcut precedes area numbers and other aliases.
                        if let Some(keys) = window.bindings_for_action(action.as_ref()).first() {
                            entry = entry.shortcut(keys_said(keys));
                        }
                        // Dispatch to the original focus, including Edit in a text field.
                        let target = window.focused(cx);
                        MenuItem::Entry(entry.on_select(move |window, cx| {
                            if let Some(target) = &target {
                                target.dispatch_action(action.as_ref(), window, cx);
                            } else {
                                window.dispatch_action(action.boxed_clone(), cx);
                            }
                        }))
                    }
                })
            })
            .collect()
    }

    /// A binding's keys as Windows and Linux write them: `Ctrl+Shift+N`.
    fn keys_said(binding: &gpui::KeyBinding) -> String {
        binding
            .keystrokes()
            .iter()
            .map(|keystroke| {
                let held = keystroke.modifiers();
                let mut said = String::new();
                for (down, name) in [(held.control || held.platform, "Ctrl+"), (held.alt, "Alt+"), (held.shift, "Shift+")] {
                    if down {
                        said.push_str(name);
                    }
                }
                let key = keystroke.key();
                let mut letters = key.chars();
                said.extend(letters.next().into_iter().flat_map(char::to_uppercase).chain(letters));
                said
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}
