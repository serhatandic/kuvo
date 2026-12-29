//! A client of a Kuvo box (protocol/PROTOCOL.md), for Kuvo's GPUI app and any other Rust
//! client: finding a box and reaching it ([`BoxClient::this_mac`], [`BoxClient::machine`]), its
//! update gate ([`gate`]), its session lists ([`sessions`]), a conversation's messages
//! ([`messages`]) and what a typed text means ([`typed`]), followed live ([`follow`]).
//!
//! The box decides; this only reads its facts, changes them through its routes, and orders what's
//! drawn the way every client does (held to `protocol/vectors`). No GPUI here.
//!
//! Nothing here logs. A box's password is read only from its own record (`run/serve.json`), sent
//! only to the box's server once the process that record names is that server, and never shown
//! (`Debug` leaves it out).

pub mod accounts;
mod sign_in_return;
pub mod approval;
pub mod areas;
pub mod app_settings;
pub mod at_computer;
pub mod attachments;
pub mod asks;
pub mod suggestion;
pub mod artifacts;
pub mod background;
pub mod bot_import;
pub mod bot_memory;
pub mod bots;
pub mod browser_view;
pub mod boxes;
pub mod client;
pub mod error;
pub mod find;
pub mod first_jobs;
pub mod folders;
pub mod follow;
pub mod gate;
pub use kuvo_protocol::update_menu;
pub use kuvo_protocol::welcome;
pub use kuvo_protocol::FEATURES;
/// Sizes and relative times in the box's words ("2.5 MB", "3h ago"), by the one rule it words
/// every size and time it sends by: for bytes only this app holds (a pasted picture, a tile before
/// its box says it) and a time that ticks on screen between the box's answers.
pub use kuvo_protocol::display_words;
pub use kuvo_protocol::section_lines::{self, SectionLine};
/// What a bot's row says, by the one rule its box words it by: for a row an older box sent
/// unworded, and for an age that keeps counting while the box can't be heard.
pub use kuvo_protocol::bot_words;
pub mod git;
pub mod help;
pub mod group_chats;
pub mod ids;
pub mod library;
pub mod marketplace;
pub mod image_names;
pub mod info;
pub mod install;
pub mod line;
pub mod lines;
pub mod link;
pub mod mentions;
pub mod local;
pub mod look;
pub mod messages;
pub mod models;
pub mod moves;
pub mod notices;
pub use kuvo_words::own_tools;
pub mod parts;
pub mod paths;
pub mod permissions;
pub mod pictures;
pub mod plans;
pub mod plan_caps;
pub mod place;
pub mod printed;
pub mod project_place;
pub mod project_starts;
pub mod pty;
pub mod queue;
pub mod quoting;
pub mod recall;
pub mod search;
pub mod session_actions;
pub mod session_context;
pub mod sessions;
pub mod subagents;
pub mod settings;
pub mod settings_pages;
pub mod setup;
pub mod shown_files;
pub mod side_chats;
mod socket;
mod wait;
#[cfg(feature = "stand-in")]
pub mod ssh;
pub mod stale;
#[cfg(feature = "stand-in")]
pub mod stand_in_contract;
pub mod this_app;
pub mod transport;
pub mod typed;
pub mod vault;
pub mod work_queue;

pub use client::{BoxClient, Draft, Sent, WorkCounts};
pub use parts::{Delivery, Parts, Sending};
pub use error::{Error, Refusal, Result};
pub use follow::{ConversationUpdate, Follow, ListUpdate, Timing};
pub use gate::Gate;
pub use info::BoxInfo;
pub use messages::{Activity, Conversation, Message, Where};
pub use sessions::{Listing, Sidebar};
#[cfg(feature = "stand-in")]
pub use ssh::SshBox;

pub mod wakes;
#[cfg(test)]
mod later_tests;
