//! Kuvo, the desktop client of a Kuvo box, drawn with GPUI: a window with a rail of areas (Sessions,
//! Bots, Work Queue, Computers, Settings), each area's sidebar beside it, the box's sessions, a
//! conversation followed live, and the composer. It decides nothing the box decides: it
//! reads the box's facts through `kuvo_box`, changes them through its routes, and draws.
//!
//! `main.rs` opens it; `bin/shots.rs` renders its screens offscreen; `stand_in` (the `stand-in`
//! feature) is a made-up box it runs against without touching a real one.

pub mod activity_sections;
pub mod agent_rows;
pub mod app_menu;
pub mod area;
pub mod areas;
pub mod ask_card;
pub mod blocked;
pub mod chrome;
pub mod bot_face;
pub mod bot_import;
pub mod bots;
pub mod browser_view;
pub mod composer;
pub mod confirm_you;
pub mod create_project;
pub mod computers;
pub mod conversation;
pub mod dots;
pub mod entries;
pub mod first_run;
pub mod fleet;
pub mod groups;
pub mod help;
pub mod home;
pub mod image_viewer;
pub mod insights;
pub mod keeper;
pub mod model_picker;
pub mod moves;
mod landing;
pub mod launch;
pub mod library;
pub mod marketplace;
pub mod notifications;
pub mod overlay;
pub mod panel;
pub mod pasted;
pub mod open_shown;
pub mod pictures;
pub mod plans;
pub mod permissions;
pub mod queue;
pub mod quit_note;
pub mod quote_reply;
pub mod reduce_motion;
pub mod read_all;
pub mod remove_project;
pub mod rail;
pub mod session_card;
pub mod session_menu;
pub mod settings;
pub mod shot_points;
pub mod shown_files;
pub mod sidebar;
pub mod stale;
#[cfg(feature = "stand-in")]
pub mod stand_in;
pub mod terminal;
pub mod time;
pub mod title_bar;
pub mod todo_list;
pub mod tool_step;
pub mod updates;
pub mod usage_note;
pub mod waking;
pub mod work_bars;
pub mod workspace;
pub mod yours;

use gpui::{App, KeyBinding, actions};

pub use home::Home;
pub use workspace::Workspace;

actions!(kuvo, [NewSession, OpenFolder, ToggleAppearance, Quit, TogglePanel, ToggleSidebar, ShowChanges, ShowFiles, CheckForUpdates]);

/// Binds the app's keys, after the blocks' (so "/"'s list takes its keys ahead of the field's).
mod wakes;

pub fn bind_keys(cx: &mut App) {
    wakes::bind_keys(cx);
    kuvo_ui::bind_keys(cx);
    composer::bind_keys(cx);
    conversation::bind_keys(cx);
    queue::bind_keys(cx);
    model_picker::bind_keys(cx);
    sidebar::bind_keys(cx);
    session_menu::bind_keys(cx);
    area::bind_keys(cx);
    panel::changes::bind_keys(cx);
    terminal::bind_keys(cx);
    app_menu::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-n", NewSession, Some("Workspace")),
        KeyBinding::new("cmd-o", OpenFolder, Some("Workspace")),
        // The open area's sidebar folded away or brought back; keep ⌘0 as an alias.
        KeyBinding::new("cmd-b", ToggleSidebar, Some("Workspace")),
        KeyBinding::new("cmd-0", ToggleSidebar, Some("Workspace")),
        // As the Mac app's: Show Panel, Show Changes, Show Files.
        KeyBinding::new("cmd-alt-0", TogglePanel, Some("Workspace")),
        KeyBinding::new("cmd-alt-i", ShowChanges, Some("Workspace")),
        KeyBinding::new("cmd-alt-f", ShowFiles, Some("Workspace")),
        KeyBinding::new("cmd-shift-l", ToggleAppearance, Some("Workspace")),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    #[cfg(windows)]
    command_as_control(cx);
}

/// Windows has no Command key: each ⌘ binding takes Ctrl in its place, and a Control binding of
/// the Mac's on the same keys (a text field's Emacs moves) gives way to it.
#[cfg(windows)]
fn command_as_control(cx: &mut App) {
    // (Its keys as they're written, with Ctrl for ⌘.)
    let said = |binding: &KeyBinding| -> String {
        let strokes = binding.keystrokes().iter().map(|stroke| {
            let held = stroke.inner().modifiers;
            let mut text = String::new();
            for (down, name) in [(held.control || held.platform, "ctrl-"), (held.alt, "alt-"), (held.shift, "shift-"), (held.function, "fn-")] {
                if down {
                    text.push_str(name);
                }
            }
            text + &stroke.inner().key
        });
        strokes.collect::<Vec<_>>().join(" ")
    };
    let keymap = cx.key_bindings();
    let bindings: Vec<(String, bool, Box<dyn gpui::Action>, Option<std::rc::Rc<gpui::KeyBindingContextPredicate>>, Option<gpui::SharedString>)> = keymap
        .borrow()
        .bindings()
        .map(|binding| {
            let command = binding.keystrokes().iter().any(|stroke| stroke.inner().modifiers.platform);
            (said(binding), command, binding.action().boxed_clone(), binding.predicate(), binding.action_input())
        })
        .collect();
    let taken: std::collections::HashSet<String> = bindings.iter().filter(|binding| binding.1).map(|binding| binding.0.clone()).collect();
    let rebound: Vec<KeyBinding> = bindings
        .into_iter()
        .filter(|(keys, command, ..)| *command || !taken.contains(keys))
        .filter_map(|(keys, _, action, context, input)| KeyBinding::load(&keys, action, context, false, input, cx).ok())
        .collect();
    cx.clear_key_bindings();
    cx.bind_keys(rebound);
}
