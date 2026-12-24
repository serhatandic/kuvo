//! The Work Queue files and their resident routes.

mod assignees;
mod attachments;
mod badge;
mod find;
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
pub use memory::highest_number;
pub(crate) use github::GitHubSignIn;
pub(crate) use routes::{local_work_queue_app, typed};
pub use routes::{Network, Runtime, register};

/// Told when another program changed the queue's files and they're read here again.
pub fn outside_changes() -> tokio::sync::watch::Receiver<()> {
    store::outside_changes()
}
