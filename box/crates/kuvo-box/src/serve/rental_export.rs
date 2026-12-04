//! Export Boat's verified snapshot generations directly to the buying computer. The account
//! broker never receives the disk bytes. An archive is data, never executed or auto-extracted.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{io, path::{Path, PathBuf}, time::Duration};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

const LIMIT: u64 = 1024 * 1024 * 1024 * 1024;
const INVENTORY_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    snapshot_id: String,
    generation: u32,
    chunks: Vec<Chunk>,
    inventory: Option<Inventory>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Chunk { snapshot_id: String, generation: u32, chunk_index: u32, size_bytes: u64, sha256: String, signed_url: String }
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Inventory { signed_url: String }

fn invalid() -> io::Error { io::Error::other("The snapshot export could not be verified.") }

fn url(text: &str) -> io::Result<reqwest::Url> {
    let url = reqwest::Url::parse(text).map_err(|_| invalid())?;
    if url.username() != "" || url.password().is_some() || url.fragment().is_some()
        || !(url.scheme() == "https" || (cfg!(debug_assertions) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1"))) {
        return Err(invalid());
    }
    Ok(url)
}

async fn transfer(http: &reqwest::Client, url: &str, file: &mut tokio::fs::File, max: u64) -> io::Result<(u64, String)> {
    let mut response = http.get(self::url(url)?).send().await.map_err(|_| invalid())?.error_for_status().map_err(|_| invalid())?;
    if response.content_length().is_some_and(|length| length > max) { return Err(invalid()); }
    let mut count = 0u64;
    let mut digest = Sha256::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| invalid())? {
        count = count.checked_add(bytes.len() as u64).filter(|count| *count <= max).ok_or_else(invalid)?;
        digest.update(&bytes);
        file.write_all(&bytes).await?;
    }
    Ok((count, format!("{:x}", digest.finalize())))
}

pub(super) async fn download(home: &Path, manifest: serde_json::Value, cancel: CancellationToken) -> io::Result<(PathBuf, u32)> {
    let mut manifest: Manifest = serde_json::from_value(manifest).map_err(|_| invalid())?;
    if manifest.chunks.is_empty() || manifest.chunks.len() > 8192 || manifest.generation >= 8192 { return Err(invalid()); }
    manifest.chunks.sort_by_key(|chunk| (chunk.generation, chunk.chunk_index));
    let mut total = 0u64;
    let mut expected = (0, 0);
    let mut snapshot = None;
    for chunk in &manifest.chunks {
        if expected.1 != 0 && chunk.generation != expected.0 && chunk.generation == expected.0 + 1 && chunk.chunk_index == 0 {
            expected = (chunk.generation, 0); snapshot = None;
        }
        if (chunk.generation, chunk.chunk_index) != expected || chunk.size_bytes == 0 || chunk.sha256.len() != 64
            || !chunk.sha256.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            || snapshot.is_some_and(|id: &str| id != chunk.snapshot_id) { return Err(invalid()); }
        self::url(&chunk.signed_url)?;
        snapshot = Some(chunk.snapshot_id.as_str());
        expected.1 = expected.1.checked_add(1).ok_or_else(invalid)?;
        total = total.checked_add(chunk.size_bytes).filter(|total| *total <= LIMIT).ok_or_else(invalid)?;
    }
    if expected.0 != manifest.generation || snapshot != Some(manifest.snapshot_id.as_str()) { return Err(invalid()); }
    if let Some(inventory) = &manifest.inventory { self::url(&inventory.signed_url)?; }
    let root = home.join("exports");
    std::fs::create_dir_all(&root)?;
    if std::fs::symlink_metadata(&root)?.file_type().is_symlink() { return Err(invalid()); }
    let folder = tempfile::Builder::new().prefix("rental-").tempdir_in(&root)?;
    let http = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(60)).build().map_err(|_| invalid())?;
    let job = async {
        let mut current = None;
        for chunk in &manifest.chunks {
            if current.as_ref().is_none_or(|(generation, _)| *generation != chunk.generation) {
                if let Some((_, file)) = current.take() { let file: tokio::fs::File = file; file.sync_all().await?; }
                let path = folder.path().join(format!("generation-{:06}.tar.zst", chunk.generation));
                current = Some((chunk.generation, tokio::fs::OpenOptions::new().create_new(true).write(true).open(path).await?));
            }
            let (_, file) = current.as_mut().expect("opened generation");
            let (bytes, digest) = transfer(&http, &chunk.signed_url, file, chunk.size_bytes).await?;
            if bytes != chunk.size_bytes || digest != chunk.sha256 { return Err(invalid()); }
        }
        if let Some((_, file)) = current.take() { file.sync_all().await?; }
        if let Some(inventory) = &manifest.inventory {
            let mut file = tokio::fs::OpenOptions::new().create_new(true).write(true).open(folder.path().join("inventory.json.zst")).await?;
            transfer(&http, &inventory.signed_url, &mut file, INVENTORY_LIMIT).await?;
            file.sync_all().await?;
        }
        // Do not retain signed URLs. The verified archive files are exported data, not backups.
        tokio::fs::write(folder.path().join("README.txt"), "This is a Boat snapshot export. The generation-*.tar.zst archives are in ascending order. Restore only into a new empty folder using a trusted archive reader; inspect links and paths before extracting. The optional inventory describes the final snapshot.\n").await?;
        Ok::<_, io::Error>(())
    };
    tokio::select! { result = job => result?, () = cancel.cancelled() => return Err(io::Error::new(io::ErrorKind::Interrupted,"Export cancelled")) }
    Ok((folder.keep(), manifest.generation + 1))
}
