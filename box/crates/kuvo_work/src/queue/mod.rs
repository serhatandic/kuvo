//! The Work Queue files and their resident routes.

mod assignees;
mod attachments;
mod badge;
mod copies;
mod acts;
mod github;
pub use github::session_prs;
mod items;
mod labels;
mod memory;
mod mentions;

mod migration;
mod numbers;
mod reads;
mod refs;
mod retries;

mod routes;
mod sessions;
mod status;
mod store;
mod storage;
mod told;
mod view;
mod waiting;

pub use acts::{LibraryForward, MarketplaceForward};
pub use items::{Activity, StartLink};
pub use reads::Reads;

/// What the sign-in routes answer: Settings › Accounts in one read.
pub const SIGN_IN_FEATURES: &[&str] = &["accounts.catalog", "setup.ready", "sign-in.return", "sign-in.forward"];
pub use routes::{Network, Runtime, register};
