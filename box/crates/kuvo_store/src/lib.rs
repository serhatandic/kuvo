//! The box's home, on-disk encodings and durable storage primitives.

#[macro_use]
extern crate kuvo_log;

pub mod age;
pub mod agent_rules;
pub mod asked;
pub mod at_computer;
pub mod attachment_changes;
pub mod background;
mod by_rows;
pub mod bot_note;
pub mod bot_turns;
pub mod bot_words;
pub mod credentials;
#[cfg(all(unix, debug_assertions))]
pub mod debug_timer_report;
#[cfg(all(unix, debug_assertions))]
pub mod test_cuts;
#[cfg(debug_assertions)]
pub mod test_queue;
#[cfg(debug_assertions)]
pub mod test_stop;
pub mod declarations;
pub mod diff;
pub mod fence;
pub mod file_kinds;
pub mod files;
pub mod send_order;
pub mod folders;
pub mod peer_copies;
pub mod plan_refusal;
pub mod message_files;
pub mod messages;
pub mod move_fence;
pub mod moving;
pub mod starting;
pub mod message_origin;
pub mod message_scan;
pub mod format;
pub mod home;
pub mod kept_file;
pub mod insight_rollup;
pub mod layout;
pub mod locks;
pub mod rental;
pub mod replaced;
pub use kuvo_protocol::release_version;
pub mod sqlite;
pub mod session_news;
pub mod session_rules;
pub mod session_seed;
pub mod time_labels;
pub mod kuvo_updates;
pub mod new_sessions;
pub mod pins;
pub mod your_instructions;
pub mod once;
pub mod own_tools;
pub mod shown;
pub mod queue_preferences;
pub mod row_groups;
pub mod vault_list;
pub mod vault_rows;
pub mod wakes;
pub mod tidy;
pub mod turn_why;
pub mod work;
pub mod work_queue;

/// The time since 1970 on this computer's clock (none before it): the one place the box reads
/// the wall clock as a number. Each view below names its unit.
pub fn since_epoch() -> std::time::Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// Milliseconds since 1970 on this computer's clock.
pub fn now_ms() -> i64 {
    i64::try_from(since_epoch().as_millis()).unwrap_or(i64::MAX)
}

/// Milliseconds since 1970 on this computer's clock, for what keeps them unsigned.
pub fn now_ms_u64() -> u64 {
    u64::try_from(since_epoch().as_millis()).unwrap_or(u64::MAX)
}

/// How long an open edit holds its queued message without the editor renewing it: longer than
/// the slowest heartbeat on any path (10 s through the relay, 5 s locally, plus network jitter).
pub const EDIT_HOLD_LEASE_MS: u64 = 60_000;

/// Seconds since 1970 on this computer's clock.
pub fn now_secs() -> i64 {
    i64::try_from(since_epoch().as_secs()).unwrap_or(i64::MAX)
}

pub mod settings;
pub mod settings_store;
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

pub mod vault_ssh;
pub mod skills;

pub mod opencode;

pub mod secret_places;
