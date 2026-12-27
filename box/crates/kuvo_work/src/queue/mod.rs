//! The Work Queue and its routes.

mod assignees;
mod attachments;
mod badge;
mod bringing;
mod find;
mod copies;
mod acts;
mod github;
pub use github::session_prs;
mod items;
mod labels;
mod mentions;

mod numbers;
mod reads;
mod refs;
mod retries;

mod routes;
mod saved;
mod sessions;
mod status;
mod store;
mod told;
mod turns;
mod view;
mod waiting;

pub use acts::{LibraryForward, MarketplaceForward};
pub use items::StartLink;
pub use reads::Reads;
pub(crate) use github::GitHubSignIn;
pub(crate) use routes::{local_work_queue_app, typed};
pub use routes::{Network, Runtime, register};

/// Told after each change of the queue saved here.
pub fn changes() -> tokio::sync::watch::Receiver<u64> {
    store::writes()
}
