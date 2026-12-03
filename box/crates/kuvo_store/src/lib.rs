//! The box's home, on-disk encodings and durable storage primitives.

pub mod background;
#[cfg(all(unix, debug_assertions))]
pub mod debug_timer_report;
pub mod declarations;
pub mod diff;
pub mod files;
pub mod format;
pub mod home;
pub mod layout;
pub mod locks;
pub mod release_version;
pub mod sqlite;
pub mod session_seed;
pub mod time_labels;
pub mod new_sessions;
pub mod your_instructions;
pub mod queue_preferences;

/// Milliseconds since 1970 on this computer's clock.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

pub mod settings;
pub mod subagents;
pub mod queue_session;

pub mod projects;

pub mod link;

#[cfg(unix)]
pub mod vault_ssh;
pub mod skills;
