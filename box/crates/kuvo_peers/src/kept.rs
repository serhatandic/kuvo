//! Disposable peer copies. Each file has one resident writer.

use std::{fs, io, path::Path};

use serde::{Serialize, de::DeserializeOwned};

pub fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

pub fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    kuvo_store::files::write_atomic(path, &serde_json::to_vec(value)?)
}

pub(crate) fn write_durable(path: &Path, value: &impl Serialize) -> io::Result<()> {
    write(path, value)
}

/// Retire the oldest disposable pages of one computer. Protect the current write
/// even where several pages share the same modification time.
pub(crate) fn trim_pages(directory: &Path, limit: usize, current: &[&Path]) -> io::Result<()> {
    let mut copies: Vec<_> = fs::read_dir(directory)?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .collect();
    if copies.len() > limit {
        let excess = copies.len() - limit;
        copies.retain(|entry| !current.contains(&entry.path().as_path()));
        copies.sort_by_cached_key(|entry| {
            (entry.metadata().and_then(|meta| meta.modified()).ok(), entry.file_name())
        });
        for entry in copies.into_iter().take(excess) {
            kuvo_store::files::remove_file_synced(&entry.path())?;
        }
    }
    Ok(())
}
