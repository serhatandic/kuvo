//! Read-only descriptions of the bindings installed in this running app.
use gpui::App;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub area: String,
    pub title: String,
    pub keys: String,
    pub context: String,
}

pub fn read(cx: &App) -> Vec<Shortcut> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    // (In the order the keymap registers them, as each feature binds its own.)
    keymap.bindings().filter_map(|binding| {
        let name = binding.action().name();
        // (Nor a key left to a terminal's shell, `crate::command_as_control`.)
        if standard(name) || gpui::is_no_action(binding.action()) { return None; }
        let (area, title) = match name {
            "composer::CommandEnter" if crate::yours::now(cx).general.send_with == crate::yours::SendWith::CommandReturn =>
                ("Writing a message", "Send"),
            _ => title(name).unwrap_or(("General", "Shortcut")),
        };
        Some(Shortcut {
            area: area.into(),
            title: title.into(),
            keys: binding.keystrokes().iter().map(|key| glyphs(key.inner())).collect::<Vec<_>>().join(" "),
            context: binding.predicate().map(|p| p.to_string()).unwrap_or_default(),
        })
    }).collect()
}

/// A keystroke as a Mac's menus write it: its modifiers' glyphs in the Mac's order, then its key
/// (a glyph where the Mac has one that reads as a key, a short word where its glyph would read
/// as an icon: "esc" for ⎋, "space").
pub fn glyphs(stroke: &gpui::Keystroke) -> String {
    let modifiers = &stroke.modifiers;
    let mut said = String::new();
    for (on, glyph) in [(modifiers.function, "fn "), (modifiers.control, "⌃"), (modifiers.alt, "⌥"), (modifiers.shift, "⇧"), (modifiers.platform, "⌘")] {
        if on {
            said.push_str(glyph);
        }
    }
    said.push_str(&match stroke.key.as_str() {
        "enter" => "↩".to_owned(),
        "escape" => "esc".to_owned(),
        "backspace" => "⌫".to_owned(),
        "delete" => "⌦".to_owned(),
        "tab" => "⇥".to_owned(),
        "space" => "space".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "home" => "↖".to_owned(),
        "end" => "↘".to_owned(),
        "pageup" => "⇞".to_owned(),
        "pagedown" => "⇟".to_owned(),
        key if key.chars().count() == 1 => key.to_uppercase(),
        // (F1…F12 and the rest, as named.)
        key => {
            let mut chars = key.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
        }
    });
    said
}

/// Standard macOS text and menu navigation stays out of the app shortcut list.
pub fn standard(name: &str) -> bool {
    name.starts_with("text_field::") || name.starts_with("menu::")
}

/// Words for actions, independent of the live keymap that supplies their keys and contexts.
/// Tests require a title for every installed action, including standard editing actions.
pub fn title(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "kuvo::NewSession" => ("General", "New session"),
        "kuvo::OpenFolder" => ("General", "New project"),
        "kuvo::ToggleAppearance" => ("General", "Switch light and dark"),
        "kuvo::Quit" => ("General", "Quit Kuvo"),
        "kuvo::TogglePanel" => ("General", "Show or hide the side panel"),
        "kuvo::FillPanel" => ("General", "Expand or shrink the side panel"),
        "kuvo::ToggleSidebar" => ("General", "Show or hide the sidebar"),
        "kuvo::ShowChanges" => ("General", "Show Changes"),
        "kuvo::ShowFiles" => ("General", "Show Files"),
        "area::ShowSettings" => ("Going places", "Open Settings"),
        "area::ShowAccounts" => ("Going places", "Open Accounts"),
        "area::ShowQueue" => ("Going places", "Show Work Queue"),
        "area::ShowBots" => ("Going places", "Show Bots"),
        "area::ShowChief" => ("Going places", "Show Chief"),
        "area::ShowSessions" => ("Going places", "Show Sessions"),
        "area::ShowComputers" => ("Going places", "Show Computers"),
        "area::ShowUsage" => ("Going places", "Show Insights"),
        "area::ShowLibrary" => ("Going places", "Show Library"),
        "area::ShowMarketplace" => ("Going places", "Show Marketplace"),
        "area::OpenPin" => ("Going places", "Open a pinned bot or group chat"),
        "pins::MoveEarlier" => ("Going places", "Move earlier"),
        "pins::MoveLater" => ("Going places", "Move later"),
        "area::Back" => ("Going places", "Go back"),
        "area::Forward" => ("Going places", "Go forward"),
        "app_menu::Hide" => ("General", "Hide Kuvo"),
        "app_menu::HideOthers" => ("General", "Hide other apps"),
        "app_menu::Minimize" => ("General", "Minimize the window"),
        "composer::CommandEnter" => ("Writing a message", "Queue for after the run"),
        "composer::QueueWithShift" => ("Writing a message", if cfg!(target_os = "macos") { "Queue when ⌘Return sends" } else { "Queue when Ctrl+Enter sends" }),
        "composer::ChooseModel" => ("Writing a message", "Choose model"),
        "edit_sent::SendEdit" => ("Writing a message", "Send the edited message"),
        "model_picker::Next" => ("Model picker", "Next model"),
        "model_picker::Previous" => ("Model picker", "Previous model"),
        "model_picker::ToReasoning" => ("Model picker", "Go to thinking levels"),
        "model_picker::ToModels" => ("Model picker", "Go to models"),
        "model_picker::Pick" => ("Model picker", "Pick the highlighted model"),
        "model_picker::Close" => ("Model picker", "Close model picker"),
        "model_picker::NextRail" => ("Model picker", "Next model group"),
        "model_picker::PreviousRail" => ("Model picker", "Previous model group"),
        "model_picker::LookAgain" => ("Model picker", "Look for new models"),
        "model_picker::Row1" => ("Model picker", "Pick row 1"),
        "model_picker::Row2" => ("Model picker", "Pick row 2"),
        "model_picker::Row3" => ("Model picker", "Pick row 3"),
        "model_picker::Row4" => ("Model picker", "Pick row 4"),
        "model_picker::Row5" => ("Model picker", "Pick row 5"),
        "model_picker::Row6" => ("Model picker", "Pick row 6"),
        "model_picker::Row7" => ("Model picker", "Pick row 7"),
        "model_picker::Row8" => ("Model picker", "Pick row 8"),
        "model_picker::Row9" => ("Model picker", "Pick row 9"),
        "composer::TakeSuggestion" => ("Writing a message", "Write what’s suggested"),
        "composer::DismissSuggestion" => ("Writing a message", "Put away what’s suggested"),
        "composer::ListNext" => ("Writing a message", "Next suggestion"),
        "composer::ListPrevious" => ("Writing a message", "Previous suggestion"),
        "composer::ListPick" => ("Writing a message", "Choose suggestion"),
        "composer::ListDismiss" => ("Writing a message", "Close suggestions"),
        "sidebar::WalkNext" => ("Sidebar & sessions", "Next item"),
        "sidebar::WalkPrevious" => ("Sidebar & sessions", "Previous item"),
        "sidebar::WalkOpen" => ("Sidebar & sessions", "Open selected item"),
        "sidebar::WalkUnfold" => ("Sidebar & sessions", "Show sub-sessions"),
        "sidebar::WalkFold" => ("Sidebar & sessions", "Hide sub-sessions"),
        "sidebar::WalkLeave" => ("Sidebar & sessions", "Leave the list"),
        "search::OpenSearch" => ("General", "Search everything"),
        "search::Next" => ("Search", "Next result"),
        "search::Previous" => ("Search", "Previous result"),
        "search::Open" => ("Search", "Open the result"),
        "search::Close" => ("Search", "Close the search"),
        "conversation::Find" => ("Sidebar & sessions", "Find in conversation"),
        "bots::FindNote" => ("Sidebar & sessions", "Find a bot’s note"),
        "session_menu::RenameSession" => ("Sidebar & sessions", "Rename session"),
        "session_menu::ArchiveSession" => ("Sidebar & sessions", "Archive session"),
        "session_menu::DeleteSession" => ("Sidebar & sessions", "Delete session"),
        "browser::ZoomIn" => ("Browser", "Zoom in"),
        "browser::ZoomOut" => ("Browser", "Zoom out"),
        "browser::ActualSize" => ("Browser", "Show at actual size"),
        "queue_editor::NextField" => ("Work Queue", "Focus description"),
        "queue_editor::PreviousField" => ("Work Queue", "Focus title"),
        "queue_editor::SelectReference" => ("Work Queue", "Insert selected item reference"),
        "queue_editor::NextReference" => ("Work Queue", "Next item reference"),
        "queue_editor::PreviousReference" => ("Work Queue", "Previous item reference"),
        "queue_editor::HideReferences" => ("Work Queue", "Close item suggestions"),
        "queue_item_page::NextItem" => ("Work Queue", "Next item"),
        "queue_item_page::PreviousItem" => ("Work Queue", "Previous item"),
        "queue_item_page::FindItems" => ("Work Queue", "Search items"),
        "changes::Commit" => ("Changes & Files", "Commit changes"),
        "changes::Back" => ("Changes & Files", "Go back in Changes"),
        "files::CloseFile" => ("Changes & Files", "Close file"),
        "menu::SelectNext" => ("Editing text", "Next menu item"),
        "menu::SelectPrevious" => ("Editing text", "Previous menu item"),
        "menu::Confirm" => ("Editing text", "Choose menu item"),
        "menu::Dismiss" => ("Editing text", "Close menu"),
        "text_field::Backspace" => ("Editing text", "Delete before the caret"),
        "text_field::Delete" => ("Editing text", "Delete after the caret"),
        "text_field::DeleteWordLeft" => ("Editing text", "Delete previous word"),
        "text_field::DeleteWordRight" => ("Editing text", "Delete next word"),
        "text_field::DeleteToLineStart" => ("Editing text", "Delete to start of line"),
        "text_field::Left" => ("Editing text", "Move left"),
        "text_field::Right" => ("Editing text", "Move right"),
        "text_field::Up" => ("Editing text", "Move up"),
        "text_field::Down" => ("Editing text", "Move down"),
        "text_field::SelectLeft" => ("Editing text", "Select left"),
        "text_field::SelectRight" => ("Editing text", "Select right"),
        "text_field::SelectUp" => ("Editing text", "Select up"),
        "text_field::SelectDown" => ("Editing text", "Select down"),
        "text_field::WordLeft" => ("Editing text", "Previous word"),
        "text_field::WordRight" => ("Editing text", "Next word"),
        "text_field::SelectWordLeft" => ("Editing text", "Select previous word"),
        "text_field::SelectWordRight" => ("Editing text", "Select next word"),
        "text_field::LineStart" => ("Editing text", "Start of line"),
        "text_field::LineEnd" => ("Editing text", "End of line"),
        "text_field::SelectLineStart" => ("Editing text", "Select to start of line"),
        "text_field::SelectLineEnd" => ("Editing text", "Select to end of line"),
        "text_field::DocStart" => ("Editing text", "Start of text"),
        "text_field::DocEnd" => ("Editing text", "End of text"),
        "text_field::SelectDocStart" => ("Editing text", "Select to start of text"),
        "text_field::SelectDocEnd" => ("Editing text", "Select to end of text"),
        "text_field::SelectAll" => ("Editing text", "Select all"),
        "text_field::Copy" => ("Editing text", "Copy"),
        "text_field::Cut" => ("Editing text", "Cut"),
        "text_field::Paste" => ("Editing text", "Paste"),
        "text_field::Undo" => ("Editing text", "Undo"),
        "text_field::Redo" => ("Editing text", "Redo"),
        "text_field::Enter" => ("Editing text", "Submit"),
        "text_field::NewLine" => ("Editing text", "Insert a line"),
        "text_field::Cancel" => ("Editing text", "Cancel editing"),
        "text_field::ShowCharacterPalette" => ("Editing text", "Emoji and symbols"),
        _ => return None,
    })
}
