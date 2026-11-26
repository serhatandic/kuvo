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
pub mod seat;
pub mod service;
pub mod settings;
pub mod store;
pub mod view;

/// Group chat routes and peer seats supported by the resident.
pub const FEATURES: &[&str] = &[
    "groups",
    "groups.make",
    "groups.joinable",
    "groups.edit",
    "groups.delete",
    "groups.mentions",
    "groups.seats",
    "groups.task-title",
];
