//! Group chats kept on the computer that owns them.
pub mod changes;
pub mod clock;
pub mod discussion;
pub mod memory;
mod move_port;
pub mod named;
pub mod news;
pub mod peer;
pub mod routes;
pub mod rules;
pub mod runner;
pub mod service;
pub mod settings;
pub mod store;
pub mod view;
pub mod voice;

/// Group chat routes supported by the resident, and turns for its bots from groups elsewhere.
pub const FEATURES: &[&str] = &[
    "groups",
    "groups.make",
    "groups.joinable",
    "groups.edit",
    "groups.delete",
    "groups.mentions",
    kuvo_peers::GROUPS_TAKEN,
    "groups.task-title",
];
