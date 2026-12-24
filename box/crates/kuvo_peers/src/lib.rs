//! A computer's relay connection, paired sessions, peer mail and durable delivery.

pub mod activity;
pub mod at_computer;
mod attention;
pub mod calls;
mod computer_words;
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
pub mod session_rows;
pub mod setup_lists;
pub mod stale;
pub mod work_rows;

pub use computer_words::needs_newer_kuvo;
pub use parts::{PeerMailParts, peer_mails, usage_peer_mails, work_queue_mails};
pub const WORK_QUEUE_SNAPSHOTS: &str = "work-queue.elsewhere";
/// A computer that keeps the Work Queue on the main computer: as the main, it takes every write and
/// sends each change on; otherwise it keeps a read copy and writes through the main (#5340).
pub const WORK_QUEUE_MAIN: &str = "work-queue.main";
/// A computer that moves its own older Work Queue items to the main once, and takes another's
/// move as the main (#5340).
pub const WORK_QUEUE_MOVE: &str = "work-queue.move";
/// A computer whose bots take part in group chats held elsewhere: their turns, work and memory
/// come to it, and a group can move to it. Named for the seats earlier releases made them.
pub const GROUPS_TAKEN: &str = "groups.seats";
/// A computer whose bots answer group chats held elsewhere in their own conversations (earlier
/// ones made each a separate seat).
pub const GROUPS_OWN_TURNS: &str = "groups.own";
pub const GROUPS_DURABLE_TURNS: &str = "groups.durable-turns";
/// Peer-only capability. A resident announces it only while serving Group chats.
pub const GROUP_CHATS_PEER: &str = kuvo_protocol::group_chats::PEER_FEATURE;
