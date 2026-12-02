//! The Work Queue files and their resident routes.

mod assignees;
mod attachments;
mod copies;
mod forward;
mod github;
mod items;
mod labels;
mod mentions;

mod migration;
mod moves;
mod numbers;
mod pages;
mod peer_reads;
mod refs;

mod routes;
mod sessions;
mod status;
mod store;
mod told;
mod view;
mod waiting;

pub use moves::transfer as move_transfer;
pub use forward::{LibraryForward, MarketplaceForward};
pub use items::StartLink;

/// What the sign-in routes answer: Settings › Accounts in one read.
pub const SIGN_IN_FEATURES: &[&str] = &["accounts.catalog", "setup.ready", "sign-in.return", "sign-in.forward"];
pub use routes::{Network, Runtime, register};
