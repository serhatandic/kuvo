//! A computer's relay connection, paired sessions, peer mail and durable delivery.

#[macro_use]
extern crate kuvo_log;

pub mod activity;
pub mod at_computer;
mod attention;
pub mod calls;
mod computer_words;
pub mod copies;
pub mod copy_delta;
pub mod conversation;
pub mod devices;
pub mod directory;
pub mod forward_ledger;
mod helper_menu;
mod kept;
mod letters;
mod joining;
pub mod lists;
pub mod manage;
pub mod memory_read;
pub mod moves;
pub mod notices;
mod open;
pub mod outbox;
pub mod owner_read;
pub mod ownership;
pub mod parts;
pub mod project_link;
pub mod reach;
pub mod relay;
mod relay_routes;
pub mod remote_work;
pub mod routes;
pub mod session;
pub mod session_follow;
pub mod setup_lists;
pub mod stale;
pub mod work_rows;

pub use computer_words::needs_newer_kuvo;
pub use parts::{Answered, PeerMailParts, answer_mails, peer_mails, usage_peer_mails, work_queue_mails};
pub const WORK_QUEUE_SNAPSHOTS: &str = "work-queue.elsewhere";
/// A computer that keeps the Work Queue on the main computer: as the main, it takes every write and
/// sends each change on; otherwise it keeps a read copy and writes through the main (#5340).
pub const WORK_QUEUE_MAIN: &str = "work-queue.main";
/// It sends and takes just what changed in the queue: the main's changes one after another, each
/// checked, rather than the items they're in.
pub const WORK_QUEUE_STEPS: &str = "work-queue.steps";
/// Can take the changed fields of an item returned after a restore.
pub const WORK_QUEUE_RECOVERY: &str = "work-queue.recovery";
/// A computer that moves its own older Work Queue items to the main once, and takes another's
/// move as the main (#5340).
pub const WORK_QUEUE_MOVE: &str = "work-queue.move";
/// Peer-only capability. A resident announces it only while serving Group chats.
pub const GROUP_CHATS_PEER: &str = kuvo_protocol::group_chats::PEER_FEATURE;
