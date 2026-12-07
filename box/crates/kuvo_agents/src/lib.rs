//! Agent holders, accounts, sign-in, tools and handover.

pub mod account_check;
pub mod acp;
pub mod account_rows;
pub mod accounts;
pub mod background;
pub mod bot_memory;
pub mod catalog;
pub mod claude;
pub mod codex;
pub mod cursor;
pub mod custom_subagents;
pub mod feed;
pub mod file_change;
mod foreground;
pub mod hold;
pub mod inbox;
pub mod live_asks;
pub mod login_path;
pub mod opencode;
pub(crate) mod output_tail;
pub mod permissions;
mod pictures;
pub mod program_updates;
pub mod removed;
mod process_users;
pub mod resident;
pub mod roster;
pub mod rpc;
pub mod runtime;
pub mod runtime_packages;
pub mod session;
pub mod sequence;
pub mod session_runs;
pub mod native_carry;
pub mod session_store;
pub mod session_view;
pub mod subagent;
mod snapshots;
pub mod sign_in;
mod told;
pub mod tool_forwarder;
pub mod tool_relay;
pub mod mcp_oauth;
mod turn_projection;
pub use turn_projection::PlanLimits;
pub mod turn_facts;
pub mod turn_runtime;
pub mod turn_setup;
pub mod turn_sink;
pub mod turn_told;

pub(crate) mod skills;

/// Now, in ms, as a conversation's to-do note says how long ago its items changed.
pub(crate) fn todo_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}
