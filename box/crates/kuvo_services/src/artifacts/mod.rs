//! Artifacts record: versions, content-addressed copies, diffs, turn-end discovery,
//! attachment path relocation, and routes (`kuvo/artifacts…`, `kuvo/setup/outputs…`).

pub mod attachments;
pub mod beta_log;
pub mod changes;
pub mod database;
pub mod diff;
pub mod folders;
pub mod gone;
pub mod kinds;
pub mod paths;
pub mod policy;
pub mod prepare;
pub mod recorder;
pub mod routes;
pub mod store;
pub mod turnfiles;

pub use routes::{
    ArtifactHandle, AskedFuture, AskedOutputs, FEATURES, OUTPUTS_PAGE, OUTPUTS_PAGES_FEATURE, OUTPUTS_KIND_FEATURE,
    OutputOrder, OutputsAsk, OutputsPage, OutputsPeers, PeerOutputLatest, PeerOutputRow,
    PeerOutputs, PendingComputer, local_output_copy, outputs_page, page_of_rows, register,
};
pub use store::{ArtifactStore, StoreError, StoreOptions};
