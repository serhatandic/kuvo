//! The box's home, on-disk encodings and durable storage primitives.

pub mod background;
#[cfg(all(unix, debug_assertions))]
pub mod debug_timer_report;
pub mod declarations;
pub mod diff;
pub mod fence;
pub mod file_kinds;
pub mod files;
pub mod message_files;
pub mod format;
pub mod home;
pub mod insight_rollup;
pub mod layout;
pub mod locks;
pub mod release_version;
pub mod sqlite;
pub mod session_seed;
pub mod time_labels;
pub mod new_sessions;
pub mod your_instructions;
pub mod own_tools;
pub mod todos;
pub mod queue_preferences;

/// Milliseconds since 1970 on this computer's clock.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

pub mod settings;
pub mod subagents;

/// What to do when a helper cannot take messages itself.
pub fn helper_message_note(parent_title: Option<&str>) -> String {
    match parent_title.filter(|title| !title.trim().is_empty()) {
        Some(title) => format!("This is a helper of “{title}”. Write to it there instead."),
        None => "This helper doesn't take messages.".into(),
    }
}
pub mod queue_session;

pub mod projects;

pub mod link;

#[cfg(unix)]
pub mod vault_ssh;
pub mod skills;

pub mod opencode;

pub mod secret_places;
