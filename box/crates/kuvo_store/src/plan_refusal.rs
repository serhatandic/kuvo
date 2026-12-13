//! A computer-local refusal belongs to the account slot, across models and restarts.
//! One empty marker per provider, so unrelated accounts never overwrite one another.
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const KIND: &str = "provider.billing";

fn marker(run: &Path, provider: &str) -> PathBuf {
    run.join("agents/plan-refusals")
        .join(hex::encode(Sha256::digest(provider)))
}

pub fn active(run: &Path, provider: &str) -> bool {
    marker(run, provider).is_file()
}

pub fn set(run: &Path, provider: &str, refused: bool) {
    let path = marker(run, provider);
    let result = if refused {
        crate::files::write_atomic(&path, b"")
    } else {
        if !path.is_file() {
            return;
        }
        crate::files::remove_file_synced(&path)
    };
    if let Err(error) = result
        && (refused || error.kind() != std::io::ErrorKind::NotFound)
    {
        eprintln!("Could not update the account's plan status: {error}");
    }
}
