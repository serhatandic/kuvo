//! Export Boat's verified snapshot generations directly to the buying computer. The account
//! broker never receives the disk bytes. An archive is data, never executed or auto-extracted.
//!
//! Two ways: into this box's own `exports` folder ([`download`], the first route), or as one tar
//! stream that a client on this computer writes to the file its user picked ([`Exports`]). The
//! stream checks each chunk's length and SHA-256 as it passes and holds back the archive's end
//! until every chunk checked out, so a client that got every byte it was told of got a verified
//! export; it then says it saved them, and the export is saved.
use bytes::Bytes;
use futures_core::Stream;
use kuvo_protocol::routes::types::{
    GetKuvoComputersStatus200ComputersItemSandboxExport as Shown,
    GetKuvoComputersStatus200ComputersItemSandboxExportState as ShownState,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::{Duration, Instant}};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

const LIMIT: u64 = 1024 * 1024 * 1024 * 1024;
const INVENTORY_LIMIT: u64 = 64 * 1024 * 1024;
const README: &str = "This is a Boat snapshot export. The generation-*.tar.zst archives are in ascending order. Restore only into a new empty folder using a trusted archive reader; inspect links and paths before extracting. The optional inventory describes the final snapshot.\n";
/// The export's file format, and so its name's extension.
pub(super) const FORMAT: &str = "tar";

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

fn client() -> io::Result<reqwest::Client> {
    // (The service sits behind a proxy that may turn away requests naming no client.)
    reqwest::Client::builder().no_proxy().user_agent("Kuvo").redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(60)).build().map_err(|_| invalid())
}

/// The manifest, checked: its chunks in order, each generation whole, all of one snapshot.
fn checked(manifest: serde_json::Value) -> io::Result<Manifest> {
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
    Ok(manifest)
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
    let manifest = checked(manifest)?;
    let root = home.join("exports");
    std::fs::create_dir_all(&root)?;
    if std::fs::symlink_metadata(&root)?.file_type().is_symlink() { return Err(invalid()); }
    let folder = tempfile::Builder::new().prefix("rental-").tempdir_in(&root)?;
    let http = client()?;
    let job = async {
        let mut current = None;
        for chunk in &manifest.chunks {
            if current.as_ref().is_none_or(|(generation, _)| *generation != chunk.generation) {
                if let Some((_, file)) = current.take() { let file: tokio::fs::File = file; file.sync_all().await?; }
                let path = folder.path().join(generation_name(chunk.generation));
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
        tokio::fs::write(folder.path().join("README.txt"), README).await?;
        Ok::<_, io::Error>(())
    };
    tokio::select! { result = job => result?, () = cancel.cancelled() => return Err(io::Error::new(io::ErrorKind::Interrupted,"Export cancelled")) }
    Ok((folder.keep(), manifest.generation + 1))
}

fn generation_name(generation: u32) -> String { format!("generation-{generation:06}.tar.zst") }

// ------------------------------------------------------------------------------------------------
// The export as one stream, for a client to save where its user picked.

/// How an export to a client's file stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State { Exporting, Verifying, Saved, Failed }

struct Job {
    /// This export, among the rental's: a later one replaces it.
    run: u64,
    state: State,
    done: u64,
    total: u64,
    /// When every byte was sent, the archive's end last, after each chunk checked out.
    sent: Option<Instant>,
    path: Option<String>,
    cancel: CancellationToken,
}

/// The exports to clients' files under way or done here, by rental id. Each change is told
/// through `told` (the Computers rows carry them).
#[derive(Clone)]
pub(super) struct Exports {
    jobs: Arc<Mutex<BTreeMap<String, Job>>>,
    told: Arc<dyn Fn() + Send + Sync>,
    runs: Arc<std::sync::atomic::AtomicU64>,
}

/// One entry of the export's tar: its name, size and where its bytes come from.
struct Entry { name: String, size: u64, from: From }
enum From { Bytes(Bytes), Chunks(Vec<Chunk>) }

/// A checked export, ready to stream: its entries and the archive's exact length.
pub(super) struct Archive { entries: Vec<Entry>, total: u64, http: reqwest::Client, mtime: u64 }

fn padded(size: u64) -> u64 { size.div_ceil(512) * 512 }

impl Archive {
    /// The manifest checked, and its small parts (the inventory) read now, so the whole length is
    /// known before the first byte.
    pub(super) async fn prepare(manifest: serde_json::Value) -> io::Result<Self> {
        let manifest = checked(manifest)?;
        let http = client()?;
        let mut entries = vec![Entry { name: "README.txt".into(), size: README.len() as u64, from: From::Bytes(Bytes::from_static(README.as_bytes())) }];
        if let Some(inventory) = &manifest.inventory {
            let mut response = http.get(url(&inventory.signed_url)?).send().await.map_err(|_| invalid())?.error_for_status().map_err(|_| invalid())?;
            let mut bytes = Vec::new();
            while let Some(part) = response.chunk().await.map_err(|_| invalid())? {
                if (bytes.len() + part.len()) as u64 > INVENTORY_LIMIT { return Err(invalid()); }
                bytes.extend_from_slice(&part);
            }
            entries.push(Entry { name: "inventory.json.zst".into(), size: bytes.len() as u64, from: From::Bytes(bytes.into()) });
        }
        let mut generations: BTreeMap<u32, Vec<Chunk>> = BTreeMap::new();
        for chunk in manifest.chunks { generations.entry(chunk.generation).or_default().push(chunk); }
        for (generation, chunks) in generations {
            let size = chunks.iter().map(|chunk| chunk.size_bytes).sum();
            entries.push(Entry { name: generation_name(generation), size, from: From::Chunks(chunks) });
        }
        let total = entries.iter().map(|entry| 512 + padded(entry.size)).sum::<u64>() + 1024;
        let mtime = kuvo_store::since_epoch().as_secs();
        Ok(Self { entries, total, http, mtime })
    }

    pub(super) fn total(&self) -> u64 { self.total }
}

fn header(name: &str, size: u64, mtime: u64) -> io::Result<Bytes> {
    let mut header = tar::Header::new_ustar();
    header.set_path(name)?;
    header.set_size(size);
    header.set_mode(0o644);
    header.set_mtime(mtime);
    header.set_entry_type(tar::EntryType::Regular);
    header.set_cksum();
    Ok(Bytes::copy_from_slice(header.as_bytes()))
}

/// A client that got every byte says it saved them within this long, else it's failed.
const SAVE_WITHIN: Duration = Duration::from_secs(120);

/// An export taken before its archive is ready: one at a time per rental. Dropped unstreamed
/// (the account or the provider refused it), it's forgotten; its refusal is the client's to say.
pub(super) struct Reserved { ending: Ending }

/// Ends an export whose stream stopped before its end: failed, or gone if it was cancelled or
/// never began.
struct Ending { exports: Exports, rental: String, run: u64, streaming: bool }
impl Drop for Ending {
    fn drop(&mut self) {
        let mut jobs = self.exports.jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(job) = jobs.get_mut(&self.rental).filter(|job| job.run == self.run && job.sent.is_none()) {
            if job.cancel.is_cancelled() || !self.streaming { jobs.remove(&self.rental); } else { job.state = State::Failed; }
            drop(jobs);
            (self.exports.told)();
        }
    }
}

/// A job sent whole whose client never said it saved it has failed.
fn settle(job: &mut Job) {
    if job.state == State::Verifying && job.sent.is_some_and(|at| at.elapsed() >= SAVE_WITHIN) {
        job.state = State::Failed;
    }
}

impl Exports {
    pub(super) fn new(told: impl Fn() + Send + Sync + 'static) -> Self {
        Self { jobs: Arc::default(), told: Arc::new(told), runs: Arc::default() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Job>> {
        let mut jobs = self.jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        jobs.values_mut().for_each(settle);
        jobs
    }

    /// Takes `rental`'s export, unless one is under way (only one at a time): from here, a second
    /// asks in vain until this one ends.
    pub(super) fn reserve(&self, rental: &str) -> Option<Reserved> {
        let mut jobs = self.lock();
        if jobs.get(rental).is_some_and(|job| job.state == State::Exporting) {
            return None;
        }
        let run = self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        jobs.insert(rental.to_owned(), Job { run, state: State::Exporting, done: 0, total: 0, sent: None, path: None, cancel: CancellationToken::new() });
        drop(jobs);
        (self.told)();
        Some(Reserved { ending: Ending { exports: self.clone(), rental: rental.to_owned(), run, streaming: false } })
    }

    /// Streams `archive` as the reserved export, from its start.
    pub(super) fn stream(&self, reserved: Reserved, archive: Archive) -> impl Stream<Item = io::Result<Bytes>> + Send + 'static {
        let Reserved { mut ending } = reserved;
        ending.streaming = true;
        let (run, rental) = (ending.run, ending.rental.clone());
        let cancel = match self.lock().get_mut(&rental).filter(|job| job.run == run) {
            Some(job) => { job.total = archive.total; job.cancel.clone() }
            // (Cancelled while it was being prepared: a stream that ends at once.)
            None => { let cancel = CancellationToken::new(); cancel.cancel(); cancel }
        };
        (self.told)();
        let exports = self.clone();
        async_stream::try_stream! {
            // (Its ending is held from the start: a body dropped before it's read ends it too.)
            let ending = ending;
            if cancel.is_cancelled() { Err(io::Error::new(io::ErrorKind::Interrupted, "Export cancelled"))?; }
            let mut told = Instant::now();
            let mut done = 0u64;
            let progress = |done: u64, told: &mut Instant, now: bool| {
                if let Some(job) = exports.lock().get_mut(&rental).filter(|job| job.run == run) { job.done = done; }
                if now || told.elapsed() >= Duration::from_millis(500) { *told = Instant::now(); (exports.told)(); }
            };
            let Archive { entries, http, mtime, .. } = archive;
            for entry in entries {
                let head = header(&entry.name, entry.size, mtime)?;
                done += head.len() as u64;
                yield head;
                match entry.from {
                    From::Bytes(bytes) => { done += bytes.len() as u64; yield bytes; }
                    From::Chunks(chunks) => for chunk in chunks {
                        if cancel.is_cancelled() { Err(io::Error::new(io::ErrorKind::Interrupted, "Export cancelled"))?; }
                        let mut response = http.get(url(&chunk.signed_url)?).send().await.map_err(|_| invalid())?.error_for_status().map_err(|_| invalid())?;
                        if response.content_length().is_some_and(|length| length != chunk.size_bytes) { Err(invalid())?; }
                        let mut count = 0u64;
                        let mut digest = Sha256::new();
                        loop {
                            let part: io::Result<Option<Bytes>> = tokio::select! {
                                part = response.chunk() => part.map_err(|_| invalid()),
                                () = cancel.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "Export cancelled")),
                            };
                            let Some(part) = part? else { break };
                            count = count.checked_add(part.len() as u64).filter(|count| *count <= chunk.size_bytes).ok_or_else(invalid)?;
                            digest.update(&part);
                            done += part.len() as u64;
                            yield part;
                            progress(done, &mut told, false);
                        }
                        if count != chunk.size_bytes || format!("{:x}", digest.finalize()) != chunk.sha256 { Err(invalid())?; }
                    },
                }
                let pad = padded(entry.size) - entry.size;
                if pad > 0 { done += pad; yield Bytes::from(vec![0; pad as usize]); }
            }
            // Every chunk checked out: only now the archive's end, and the client's save is checked
            // (marked first: a server stops reading once the length it said is sent, and a client
            // that missed the end says fewer bytes than that).
            if let Some(job) = exports.lock().get_mut(&rental).filter(|job| job.run == run) { job.state = State::Verifying; job.sent = Some(Instant::now()); job.done = job.total; }
            progress(done + 1024, &mut told, true);
            drop(ending);
            yield Bytes::from(vec![0; 1024]);
        }
    }

    /// The client saved `bytes` of `rental`'s export, at `path`: saved and verified if that's all
    /// of what was sent, after every chunk checked out; failed otherwise.
    pub(super) fn saved(&self, rental: &str, bytes: u64, path: Option<String>) -> Option<Shown> {
        let shown = {
            let mut jobs = self.lock();
            let job = jobs.get_mut(rental)?;
            job.state = if job.sent.is_some() && job.state == State::Verifying && bytes == job.total { State::Saved } else { State::Failed };
            job.path = path.filter(|path| job.state == State::Saved && !path.is_empty() && path.len() <= 4096);
            shown(job)
        };
        (self.told)();
        Some(shown)
    }

    /// Cancels `rental`'s export (its stream stops) and forgets it, or forgets one that ended.
    pub(super) fn cancel(&self, rental: &str) -> bool {
        let removed = self.lock().remove(rental);
        if let Some(job) = &removed { job.cancel.cancel(); (self.told)(); }
        removed.is_some()
    }

    pub(super) fn shown(&self, rental: &str) -> Option<Shown> {
        self.lock().get(rental).map(shown)
    }
}

/// A size in the units it reads best in: "4.2 GB", "880 MB", "12 KB".
pub(super) fn size(bytes: u64) -> String {
    let (unit, scale) = [("GB", 1e9), ("MB", 1e6), ("KB", 1e3)].into_iter().find(|(_, scale)| bytes as f64 >= *scale).unwrap_or(("bytes", 1.0));
    if scale == 1.0 { return format!("{bytes} bytes"); }
    let value = bytes as f64 / scale;
    if value >= 100.0 { format!("{value:.0} {unit}") } else { format!("{value:.1} {unit}") }
}

/// Two sizes in the larger one's unit: "1.4 / 4.2 GB".
fn sizes(done: u64, total: u64) -> String {
    let (unit, scale) = [("GB", 1e9), ("MB", 1e6), ("KB", 1e3)].into_iter().find(|(_, scale)| total as f64 >= *scale).unwrap_or(("bytes", 1.0));
    if scale == 1.0 { return format!("{done} / {total} bytes"); }
    format!("{:.1} / {:.1} {unit}", done as f64 / scale, total as f64 / scale)
}

/// The words a client shows of an export, as it stands.
fn shown(job: &Job) -> Shown {
    let percent = if job.total == 0 { 0 } else { (job.done.saturating_mul(100) / job.total).min(100) };
    let (state, words, short) = match job.state {
        State::Exporting => (ShownState::Exporting, format!("Exporting… {}", sizes(job.done, job.total)), format!("Exporting… {percent}%")),
        State::Verifying => (ShownState::Verifying, "Verifying…".into(), "Verifying…".into()),
        State::Saved => (ShownState::Saved, format!("✓ Saved ({}, verified)", size(job.total)), "Exported".into()),
        State::Failed => (ShownState::Failed, "Download failed".into(), "Export failed".into()),
    };
    Shown {
        state,
        words,
        short,
        done_bytes: job.done.into(),
        total_bytes: Some(job.total.into()),
        path: job.path.clone(),
        cancel_label: matches!(job.state, State::Exporting | State::Verifying).then(|| "Cancel Export".into()),
        retry_label: (job.state == State::Failed).then(|| "Try Again".into()),
        reveal_label: (job.state == State::Saved && job.path.is_some()).then(|| reveal_label().into()),
    }
}

/// The words for showing a saved file where it is, on this computer's system (a client here
/// shows it).
fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") { "Reveal in Finder" } else if cfg!(windows) { "Show in Explorer" } else { "Show in Folder" }
}

#[cfg(test)]
mod tests {
    use super::{Exports, Instant, SAVE_WITHIN, State, size, sizes};

    #[tokio::test]
    async fn it_names_itself_to_the_service() {
        assert_eq!(super::super::rental::user_agent_of(super::client().unwrap()).await.as_deref(), Some("Kuvo"));
    }

    #[test]
    fn one_export_at_a_time_and_a_save_short_of_it_fails() {
        let exports = Exports::new(|| {});
        let reserved = exports.reserve("sbx_1").expect("the first export");
        assert!(exports.reserve("sbx_1").is_none(), "a second waits until the first ends");
        drop(reserved);
        assert!(exports.shown("sbx_1").is_none(), "one refused before it streamed is forgotten");
        let reserved = exports.reserve("sbx_1").expect("taken again");
        let run = reserved.ending.run;
        std::mem::forget(reserved);
        {
            let mut jobs = exports.lock();
            let job = jobs.get_mut("sbx_1").expect("the job");
            assert_eq!(job.run, run);
            (job.state, job.total, job.sent) = (State::Verifying, 4096, Some(Instant::now()));
        }
        assert_eq!(exports.saved("sbx_1", 4000, None).map(|shown| shown.words).as_deref(), Some("Download failed"), "fewer bytes than sent");
        exports.lock().get_mut("sbx_1").expect("the job").state = State::Verifying;
        assert_eq!(exports.saved("sbx_1", 4096, Some("/tmp/x.tar".into())).map(|shown| shown.retry_label.is_none() && shown.words.starts_with("✓ Saved")), Some(true));
        assert!(exports.cancel("sbx_1") && exports.shown("sbx_1").is_none());
    }

    #[test]
    fn a_save_never_said_fails_in_time() {
        let exports = Exports::new(|| {});
        std::mem::forget(exports.reserve("sbx_2").expect("taken"));
        {
            let mut jobs = exports.jobs.lock().unwrap();
            let job = jobs.get_mut("sbx_2").expect("the job");
            (job.state, job.total, job.sent) = (State::Verifying, 4096, Instant::now().checked_sub(SAVE_WITHIN));
        }
        assert_eq!(exports.shown("sbx_2").map(|shown| shown.words).as_deref(), Some("Download failed"));
        assert!(exports.reserve("sbx_2").is_some(), "and can be tried again");
    }

    #[test]
    fn sizes_read_in_one_unit() {
        assert_eq!(sizes(1_400_000_000, 4_200_000_000), "1.4 / 4.2 GB");
        assert_eq!(size(4_200_000_000), "4.2 GB");
        assert_eq!(size(880_000_000), "880 MB");
        assert_eq!(size(512), "512 bytes");
    }
}
