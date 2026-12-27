//! Every account this computer signs in to, as Settings › Accounts lists them: OpenCode's
//! providers, the coding agents' accounts and GitHub for Work Queue. Signing in to each, the
//! sign-ins that come back from another computer's browser, and whether first run is ready.

mod account_facts;
mod ahead;
mod first_run_agents;
mod provider_reads;
mod providers;
mod returns;
mod sign_in;
mod under_way;

pub(crate) use account_facts::WORK_QUEUE;
pub use sign_in::SignIn;
pub use under_way::SigningIn;
pub(crate) use sign_in::{owner, said};

/// What the sign-in routes answer: Settings › Accounts in one read, and what to do first.
pub const FEATURES: &[&str] = &["accounts.catalog", "setup.ready", "sign-in.return", "sign-in.forward", "first.jobs"];
