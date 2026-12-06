//! The window's own controls, where the system draws none around the app's title bar.
//!
//! macOS draws the window's buttons (its traffic lights) over the title bar's left end, and the
//! app moves the window when the bar is dragged. Windows draws nothing there: the app's title bar
//! is the window's caption, as the system knows it (dragged, double-clicked, snapped), with its
//! minimize, maximize and close at the right end, drawn as Windows 11 draws them, and the app's
//! menu behind a button at the left end, where a Mac has the lights and its menu bar.

use gpui::{AnyElement, Div, InteractiveElement as _, IntoElement, ParentElement as _, Stateful, Styled as _, div, px};

/// The bar `strip` as the window's mover: what dragging it, or double-clicking it, does to the
/// window. Its own controls take their presses ([`control`]).
#[cfg(not(windows))]
pub fn mover(strip: Stateful<Div>) -> Stateful<Div> {
    strip.on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
        if event.click_count == 1 {
            window.start_window_move();
        } else if event.click_count == 2 {
            window.titlebar_double_click();
        }
    })
}

/// Windows: the bar is the window's caption to the system, which moves the window, maximizes it
/// on a double click and snaps it, as it does any window's.
#[cfg(windows)]
pub fn mover(strip: Stateful<Div>) -> Stateful<Div> {
    strip.window_control_area(gpui::WindowControlArea::Drag)
}

/// A control in the mover. On Windows it takes its presses itself, which the system's caption
/// would take otherwise; elsewhere it's as it is.
pub fn control(child: impl IntoElement) -> AnyElement {
    if cfg!(windows) { div().flex_none().occlude().child(child).into_any_element() } else { child.into_any_element() }
}

/// The plain bar of a window with nothing else in its title bar (setting up, starting, the first
/// run): the mover, and off a Mac the app's menu at its start (on Windows the window's buttons at
/// its end; Linux's window manager draws its own).
pub fn plain_bar(id: &'static str, height: f32) -> Stateful<Div> {
    let bar = mover(div().id(id).h(px(height)).flex_none());
    if cfg!(target_os = "macos") { bar } else { bar.flex().items_center().justify_between().children(menu_button()).children(window_buttons(height)) }
}

/// The app menu's button, at the title bar's left end (none on macOS, which has its menu bar).
pub fn menu_button() -> Option<AnyElement> {
    #[cfg(not(target_os = "macos"))]
    {
        Some(menu::MenuButton.into_any_element())
    }
    #[cfg(target_os = "macos")]
    {
        None
    }
}

/// The window's minimize, maximize (or restore) and close, at the title bar's right end, as
/// tall as it (none on macOS, whose own buttons are at the left).
pub fn window_buttons(height: f32) -> Option<AnyElement> {
    #[cfg(windows)]
    {
        Some(windows::CaptionButtons { height }.into_any_element())
    }
    #[cfg(not(windows))]
    {
        let _ = height;
        None
    }
}

#[cfg(windows)]
mod windows {
    use gpui::{AnyElement, App, Hsla, RenderOnce, InteractiveElement as _, IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, WindowControlArea, div, px, rgb};
    use kuvo_ui::ActiveTheme as _;

    /// Windows 11's caption buttons: 46 wide, their glyphs from its own icon font at 10.
    const BUTTON_WIDTH: f32 = 46.;
    const GLYPH_SIZE: f32 = 10.;
    const GLYPHS: &str = "Segoe Fluent Icons";
    /// Close's hover, as Windows 11 draws it, its glyph white.
    const CLOSE_HOVER: u32 = 0xC42B1C;

    #[derive(Clone, Copy)]
    enum Caption {
        Minimize,
        Maximize,
        Restore,
        Close,
    }

    impl Caption {
        fn id(self) -> &'static str {
            match self {
                Caption::Minimize => "window-minimize",
                Caption::Maximize => "window-maximize",
                Caption::Restore => "window-restore",
                Caption::Close => "window-close",
            }
        }

        /// Its glyph in Segoe Fluent Icons.
        fn glyph(self) -> &'static str {
            match self {
                Caption::Minimize => "\u{E921}",
                Caption::Maximize => "\u{E922}",
                Caption::Restore => "\u{E923}",
                Caption::Close => "\u{E8BB}",
            }
        }

        /// What the system does with a press on it: its own buttons' presses, Maximize's snap
        /// layouts on hover among them.
        fn area(self) -> WindowControlArea {
            match self {
                Caption::Minimize => WindowControlArea::Min,
                Caption::Maximize | Caption::Restore => WindowControlArea::Max,
                Caption::Close => WindowControlArea::Close,
            }
        }
    }

    #[derive(IntoElement)]
    pub(super) struct CaptionButtons {
        pub(super) height: f32,
    }

    impl RenderOnce for CaptionButtons {
        fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
            caption_buttons(self.height, window, cx)
        }
    }

    fn caption_buttons(height: f32, window: &Window, cx: &App) -> AnyElement {
        let c = cx.theme().colors.clone();
        let size = if window.is_maximized() { Caption::Restore } else { Caption::Maximize };
        let button = |caption: Caption| {
            let (hover, hover_text, pressed): (Hsla, Hsla, Hsla) = match caption {
                Caption::Close => (rgb(CLOSE_HOVER).into(), gpui::white(), Hsla::from(rgb(CLOSE_HOVER)).opacity(0.9)),
                _ => (c.hover, c.text, c.pressed),
            };
            div()
                .id(caption.id())
                .flex()
                .items_center()
                .justify_center()
                .w(px(BUTTON_WIDTH))
                .h(px(height))
                .occlude()
                .font_family(GLYPHS)
                .text_size(px(GLYPH_SIZE))
                .text_color(c.text)
                .hover(move |style| style.bg(hover).text_color(hover_text))
                .active(move |style| style.bg(pressed).text_color(hover_text))
                .window_control_area(caption.area())
                .child(caption.glyph())
        };
        div().id("window-buttons").flex().flex_none().h(px(height)).child(button(Caption::Minimize)).child(button(size)).child(button(Caption::Close)).into_any_element()
    }
}

/// The app's menu behind a button, where the system has no menu bar of its own (Windows, Linux).
#[cfg(not(target_os = "macos"))]
mod menu {
    use gpui::{AnyElement, App, AppContext as _, IntoElement, ParentElement as _, RenderOnce, Styled as _, Window, div, px};
    use kuvo_ui::menu::{Menu, MenuEntry, PopoverMenu};
    use kuvo_ui::{Button, ButtonSize, IconName, IconSize};

    #[derive(IntoElement)]
    pub(super) struct MenuButton;

    impl RenderOnce for MenuButton {
        fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
            menu_button()
        }
    }

    fn menu_button() -> AnyElement {
        let trigger = Button::icon_only("app-menu", IconName::More, "Menu").ghost().size(ButtonSize::Medium).icon_size(IconSize::Large).tooltip("Menu");
        let menu = PopoverMenu::new("app-menu-popover", trigger, |window, cx| {
            let items = crate::app_menu::title_bar_items(cx);
            let entries: Vec<_> = items
                .into_iter()
                .map(|item| item.map(|(label, action)| {
                    let keys = window.highest_precedence_binding_for_action(action.as_ref()).map(|binding| keys_said(&binding));
                    (label, action, keys)
                }))
                .collect();
            cx.new(|cx| {
                entries.into_iter().fold(Menu::new(cx), |menu, entry| match entry {
                    None => menu.separator(),
                    Some((label, action, keys)) => {
                        let entry = MenuEntry::new(label).on_select(move |window, cx| window.dispatch_action(action.boxed_clone(), cx));
                        menu.entry(match keys {
                            Some(keys) => entry.shortcut(keys),
                            None => entry,
                        })
                    }
                })
            })
        });
        div().flex_none().pl(px(8.)).child(super::control(menu)).into_any_element()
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
