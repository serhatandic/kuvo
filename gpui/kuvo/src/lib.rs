//! Kuvo, the desktop client of a Kuvo box, drawn with GPUI: a window with one sidebar
//! (bots, group chats, sessions, the Work Queue), a conversation followed live or an area's page
//! beside it, and the composer. It decides nothing the box decides: it
//! reads the box's facts through `kuvo_box`, changes them through its routes, and draws.
//!
//! `main.rs` opens it; `bin/shots.rs` renders its screens offscreen; `stand_in` (the `stand-in`
//! feature) is a made-up box it runs against without touching a real one.

#[macro_use]
extern crate kuvo_log;

pub mod activity_sections;
pub mod app_menu;
pub mod area;
pub mod areas;
pub mod ask_card;
pub mod at_computer;
pub mod blocked;
pub mod chrome;
pub mod bot_face;
pub mod bot_import;
pub mod bots;
pub mod browser_view;
pub mod chief;
pub mod composer;
pub mod confirm_you;
pub mod create_project;
pub mod computers;
pub mod join_setup;
pub mod conversation;
pub mod dots;
pub mod entries;
pub mod limit_header;
pub mod first_jobs;
pub mod fleet;
pub mod group_chats;
pub mod help;
mod whats_new;
pub mod heard_note;
pub mod home;
pub use kuvo_installed_app::links as link_handler;
pub mod one_app;
pub mod image_viewer;
pub mod insights;
pub mod keeper;
pub mod model_picker;
pub mod moves;
mod landing;
pub mod launch;
mod live;
pub mod library;
pub mod marketplace;
mod new_folder;
pub mod new_menu;
pub mod notifications;
pub mod overlay;
pub mod panel;
pub mod pasted;
pub mod open_shown;
pub mod opening;
mod older;
pub mod pictures;
pub mod plan_list;
pub mod plans;
pub mod permissions;
pub mod queue;
pub mod quit_note;
pub mod quote_reply;
mod accessibility;
pub mod reduce_motion;
pub mod read_all;
pub mod remove_kuvo;
pub mod reopen;
pub mod restart;
pub mod remove_project;
pub mod rings;
pub mod session_card;
pub mod session_menu;
pub mod shortcuts_sheet;
pub mod settings;
pub mod shot_points;
pub mod shown_files;
pub mod sidebar;
pub mod stale;
pub mod start_in;
#[cfg(feature = "stand-in")]
pub mod stand_in;
pub mod terminal;
pub mod this_app;
pub mod this_kuvo;
pub mod time;
pub mod title_bar;
mod trip;
pub mod tool_step;
#[cfg(windows)]
pub mod uninstall;
pub mod unsent;
pub mod updates;
pub mod usage_note;
pub mod waking;
pub mod project_place;
pub mod proposal;
pub mod work_bars;
pub mod workspace;
pub mod yours;

use gpui::{App, KeyBinding, actions};

pub use home::Home;
pub use workspace::Workspace;

actions!(kuvo, [NewSession, OpenFolder, ToggleAppearance, Quit, TogglePanel, FillPanel, ToggleSidebar, ShowChanges, ShowFiles, CheckForUpdates]);

/// Binds the app's keys, after the blocks' (so "/"'s list takes its keys ahead of the field's).
pub fn bind_keys(cx: &mut App) {
    kuvo_ui::bind_keys(cx);
    composer::bind_keys(cx);
    conversation::bind_keys(cx);
    queue::bind_keys(cx);
    bots::bind_keys(cx);
    model_picker::bind_keys(cx);
    sidebar::bind_keys(cx);
    workspace::search::bind_keys(cx);
    session_menu::bind_keys(cx);
    area::bind_keys(cx);
    areas::pins::bind_keys(cx);
    panel::changes::bind_keys(cx);
    terminal::bind_keys(cx);
    browser_view::zoom::bind_keys(cx);
    app_menu::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new("cmd-n", NewSession, Some("Workspace")),
        KeyBinding::new("cmd-o", OpenFolder, Some("Workspace")),
        // The sidebar hidden or brought back; keep ⌘0 as an alias.
        KeyBinding::new("cmd-b", ToggleSidebar, Some("Workspace")),
        KeyBinding::new("cmd-0", ToggleSidebar, Some("Workspace")),
        // As the Mac app's: Show Panel, Show Changes, Show Files.
        KeyBinding::new("cmd-alt-0", TogglePanel, Some("Workspace")),
        KeyBinding::new("cmd-alt-enter", FillPanel, Some("Workspace")),
        KeyBinding::new("cmd-alt-i", ShowChanges, Some("Workspace")),
        KeyBinding::new("cmd-alt-f", ShowFiles, Some("Workspace")),
        KeyBinding::new("cmd-shift-l", ToggleAppearance, Some("Workspace")),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
    #[cfg(not(target_os = "macos"))]
    command_as_control(cx);
}

/// Windows and Linux have no Command key: each ⌘ binding takes Ctrl in its place, and a Control
/// binding on the same keys in the same place gives way to it. One in another place stays: the
/// terminal's ⌘C takes nothing from a text field's Ctrl+C, nor the model picker's ⌘1 from Ctrl+1.
#[cfg(not(target_os = "macos"))]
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
    let place = |context: &Option<std::rc::Rc<gpui::KeyBindingContextPredicate>>| context.as_ref().map(|context| context.to_string());
    let taken: std::collections::HashSet<(String, Option<String>)> = bindings.iter().filter(|binding| binding.1).map(|binding| (binding.0.clone(), place(&binding.3))).collect();
    // In a terminal the Control keys are the shell's (Ctrl+B, Ctrl+N, Ctrl+R…), and on Windows
    // Ctrl+Alt is AltGr, which types characters (@ on a German keyboard): the app's shortcuts made
    // from ⌘ leave them to it there, but the terminal's own (Copy, Paste).
    let terminal = |context: &Option<std::rc::Rc<gpui::KeyBindingContextPredicate>>| context.as_ref().is_some_and(|context| context.to_string() == "Terminal");
    let terminals: std::collections::HashSet<String> = bindings.iter().filter(|binding| terminal(&binding.3)).map(|binding| binding.0.clone()).collect();
    let left: std::collections::BTreeSet<String> = bindings.iter().filter(|binding| binding.1 && !terminal(&binding.3) && !terminals.contains(&binding.0)).map(|binding| binding.0.clone()).collect();
    let mut rebound: Vec<KeyBinding> = bindings
        .into_iter()
        .filter(|(keys, command, _, context, _)| *command || !taken.contains(&(keys.clone(), place(context))))
        .filter_map(|(keys, _, action, context, input)| KeyBinding::load(&keys, action, context, false, input, cx).ok())
        .collect();
    let in_terminal = gpui::KeyBindingContextPredicate::parse("Terminal").ok().map(std::rc::Rc::new);
    rebound.extend(left.iter().filter_map(|keys| KeyBinding::load(keys, Box::new(gpui::NoAction), in_terminal.clone(), false, None, cx).ok()));
    cx.clear_key_bindings();
    cx.bind_keys(rebound);
}
