//! Export a plan-ended rental's files directly to the buying computer. The account service says what
//! they are, whatever provider holds the disk: its `chunks-v2` manifest lists the files, each its
//! chunks in order with their sizes, SHA-256s and signed links. The service never receives the
//! bytes. A file is data, never executed or auto-extracted.
//!
//! Two ways: into this box's own `exports` folder ([`Download::save`], the first route), or as one tar
//! stream that a client on this computer writes to the file its user picked ([`Exports`]). The
//! stream checks each chunk's length and SHA-256 as it passes and holds back the archive's end
//! until every chunk checked out, so a client that got every byte it was told of got a verified
//! export; it then says it saved them, and the export is saved.
mod layers;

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
/// The manifest's one format, asked for by name (without it the service answers as boxes before it read).
pub(super) const MANIFEST_FORMAT: &str = "chunks-v2";
const MAX_FILES: usize = 8192;
const MAX_CHUNKS: usize = 8192;
/// Beside the files, named for no provider (the manifest can't name a file this).
const README: &str = "This is an export of a Kuvo Sandbox's files. Each file was checked against the size and SHA-256 of its parts as it was downloaded.\n";
/// The export's file format, and so its name's extension.
pub(super) const FORMAT: &str = "tar";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest { format: String, layout: Option<String>, expires_in_seconds: Option<u64>, inventory: Option<Inventory>, entries: Vec<Listed> }
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Inventory { snapshot_id: String, object_id: String, url: String }
/// Kept only by the download. Deliberately neither Debug nor Serialize.
#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Seal { snapshot_id: String, key: zeroize::Zeroizing<String> }
/// One file of the export: its bytes are its chunks' bytes, in order.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed { name: String, size: u64, chunks: Vec<Chunk>, source_id: Option<String>, seal: Option<Seal> }
#[derive(Deserialize)]
struct Chunk { size: u64, sha256: String, url: String }

fn invalid() -> io::Error { io::Error::other("The export could not be verified.") }

fn url(text: &str) -> io::Result<reqwest::Url> {
    let url = reqwest::Url::parse(text).map_err(|_| invalid())?;
    if url.username() != "" || url.password().is_some() || url.fragment().is_some()
        || !(url.scheme() == "https" || (cfg!(debug_assertions) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1"))) {
        return Err(invalid());
    }
    Ok(url)
}

fn client() -> io::Result<reqwest::Client> {
    // (It names itself, as a proxy may turn away requests naming no client, but not its version:
    // the files come from the rented computer's storage, not from Kuvo's own service.)
    // Only the storage origin named by the service is trusted. Never put a
    // signed link in Referer, including on a redirect within that origin.
    let redirects = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() <= 3
            && attempt.previous().first().is_some_and(|first| first.origin() == attempt.url().origin())
            && url(attempt.url().as_str()).is_ok()
        {
            attempt.follow()
        } else {
            attempt.stop()
        }
    });
    reqwest::Client::builder().no_proxy().user_agent("Kuvo").referer(false).redirect(redirects)
        .connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(60)).build().map_err(|_| invalid())
}

/// A plain file name any computer can write, that fits a tar header whole (100 bytes): no folders,
/// no leading or trailing dot, no Windows device name, and not the README's.
fn plain_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let stem = name.split('.').next().unwrap_or_default().to_ascii_lowercase();
    let device = ["con", "prn", "aux", "nul"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.as_bytes()[3].is_ascii_digit());
    (1..=100).contains(&bytes.len()) && bytes[0].is_ascii_alphanumeric() && bytes[bytes.len() - 1] != b'.'
        && bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && !device && !name.eq_ignore_ascii_case("README.txt")
}

/// The manifest, checked whole: its format, every file named once with at least one chunk and its
/// size its chunks' sizes, every chunk's digest and link well formed, all within the bounds.
fn checked(manifest: serde_json::Value) -> io::Result<Manifest> {
    let manifest: Manifest = serde_json::from_value(manifest).map_err(|_| invalid())?;
    if manifest.format != MANIFEST_FORMAT || manifest.entries.is_empty() || manifest.entries.len() > MAX_FILES { return Err(invalid()); }
    let mut names = std::collections::BTreeSet::new();
    let (mut total, mut chunks) = (0u64, 0usize);
    let layered = manifest.layout.as_deref() == Some("tar-zstd");
    let sealed = manifest.entries[0].seal.is_some();
    if (manifest.layout.is_some() || sealed) && !layered { return Err(invalid()); }
    if layered != manifest.inventory.is_some() { return Err(invalid()); }
    if let Some(inventory) = &manifest.inventory {
        self::url(&inventory.url)?;
        if inventory.snapshot_id.is_empty() || inventory.snapshot_id.len() > 128 ||
            inventory.object_id.len() != 64 || !inventory.object_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid());
        }
    }
    let mut ids = std::collections::BTreeSet::new();
    for (i, entry) in manifest.entries.iter().enumerate() {
        if layered && entry.name != format!("generation-{i:06}.tar.zst") { return Err(invalid()); }
        if entry.seal.is_some() != sealed || layered != entry.source_id.is_some() { return Err(invalid()); }
        if let Some(source) = &entry.source_id {
            if source.is_empty() || source.len() > 128 || !ids.insert(source) { return Err(invalid()); }
        }
        if let Some(seal) = &entry.seal {
            if Some(&seal.snapshot_id) != entry.source_id.as_ref() { return Err(invalid()); }
            seal.cipher()?;
        }
        // (Names that differ only in case are one file on most computers.)
        if !plain_name(&entry.name) || !names.insert(entry.name.to_ascii_lowercase()) || entry.chunks.is_empty() { return Err(invalid()); }
        chunks += entry.chunks.len();
        if chunks > MAX_CHUNKS { return Err(invalid()); }
        let mut size = 0u64;
        for chunk in &entry.chunks {
            if chunk.size == 0 || chunk.sha256.len() != 64
                || !chunk.sha256.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()) { return Err(invalid()); }
            self::url(&chunk.url)?;
            size = size.checked_add(chunk.size).ok_or_else(invalid)?;
        }
        if size != entry.size { return Err(invalid()); }
        total = total.checked_add(size).filter(|total| *total <= LIMIT).ok_or_else(invalid)?;
    }
    Ok(manifest)
}

impl Manifest {
    /// Compare even parts already written. Only signed URLs may change.
    fn same_files(&self, other: &Self) -> bool {
        self.inventory.as_ref().map(|i| (&i.snapshot_id, &i.object_id)) == other.inventory.as_ref().map(|i| (&i.snapshot_id, &i.object_id))
            && self.layout == other.layout && self.entries.len() == other.entries.len() && self.entries.iter().zip(&other.entries).all(|(a, b)| {
            a.source_id == b.source_id && a.seal == b.seal && a.name == b.name && a.size == b.size && a.chunks.len() == b.chunks.len()
                && a.chunks.iter().zip(&b.chunks).all(|(x, y)| x.size == y.size && x.sha256 == y.sha256)
        })
    }
}

type Refresh = Box<dyn Fn() -> futures_util::future::BoxFuture<'static, Option<serde_json::Value>> + Send + Sync>;

pub(super) struct Download {
    manifest: Manifest,
    received: Instant,
    http: reqwest::Client,
    refresh: Refresh,
}

impl Download {
    pub(super) fn new<F>(manifest: serde_json::Value, refresh: impl Fn() -> F + Send + Sync + 'static) -> io::Result<Self>
    where F: Future<Output = Option<serde_json::Value>> + Send + 'static {
        Ok(Self { manifest: checked(manifest)?, received: Instant::now(), http: client()?, refresh: Box::new(move || Box::pin(refresh())) })
    }

    async fn renew(&mut self) -> io::Result<()> {
        let fresh = checked((self.refresh)().await.ok_or_else(invalid)?)?;
        if !self.manifest.same_files(&fresh) { return Err(invalid()); }
        self.manifest = fresh;
        self.received = Instant::now();
        Ok(())
    }

    fn expired(&self) -> bool {
        self.manifest.expires_in_seconds.is_some_and(|ttl| self.received.elapsed().as_secs() >= ttl)
    }

    /// None means the signed link was refused. Concurrent readers share the
    /// same manifest, so the caller can renew it once for the whole group.
    async fn request(&self, part: Option<(usize, usize)>) -> io::Result<Option<reqwest::Response>> {
        let chunk = part.map(|(i, j)| &self.manifest.entries[i].chunks[j]);
        let link = match chunk {
            Some(c) => &c.url,
            None => &self.manifest.inventory.as_ref().ok_or_else(invalid)?.url,
        };
        let response = self.http.get(url(link)?).send().await.map_err(transport)?;
        match response.status().as_u16() {
            200 => {
                if let Some(c) = chunk && response.content_length().is_some_and(|n| n != c.size) {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                Ok(Some(response))
            }
            401 | 403 => Ok(None),
            408 | 429 | 500..=599 => Err(io::ErrorKind::ConnectionAborted.into()),
            _ => Err(invalid()),
        }
    }

    async fn object(&mut self, part: Option<(usize, usize)>) -> io::Result<reqwest::Response> {
        if !self.expired() && let Some(response) = self.request(part).await? {
            return Ok(response);
        }
        self.renew().await.inspect_err(|_| eprintln!("Sandbox export failed to refresh the manifest"))?;
        self.request(part).await?.ok_or_else(invalid)
    }

    async fn open(&mut self, file: usize, part: usize) -> io::Result<(reqwest::Response, &Chunk)> {
        let response = self.object(Some((file, part))).await?;
        Ok((response, &self.manifest.entries[file].chunks[part]))
    }

    /// Downloads the export into a new folder of this box's `exports`, each file checked chunk by chunk;
    /// any failure removes the folder whole. Its path and how many files it holds (the README aside).
    pub(super) async fn save(mut self, home: &Path, cancel: CancellationToken) -> io::Result<(PathBuf, u32)> {
        let root = home.join("exports");
        std::fs::create_dir_all(&root)?;
        if std::fs::symlink_metadata(&root)?.file_type().is_symlink() { return Err(invalid()); }
        let folder = tempfile::Builder::new().prefix("rental-").tempdir_in(&root)?;
        let layered = self.manifest.layout.is_some();
        let files = if layered { 1 } else { u32::try_from(self.manifest.entries.len()).map_err(|_| invalid())? };
        if !layered { layers::room(home, self.wire_size())?; }
        let job = async {
            if layered {
                let rebuilt = self.rebuild(home, cancel.clone(), None, |_, _| {}).await?;
                let expected = rebuilt.size;
                layers::room(home, expected)?;
                let (file, staged) = tempfile::NamedTempFile::new_in(folder.path())?.into_parts();
                let mut file = tokio::fs::File::from_std(file);
                use futures_util::StreamExt;
                let mut data = std::pin::pin!(rebuilt.stream());
                while let Some(part) = data.next().await { file.write_all(&part?).await?; }
                file.write_all(&[0; 1024]).await?;
                sync_export(&mut file, expected).await?;
                drop(file);
                return staged.persist(folder.path().join("Sandbox.tar")).map_err(|error| error.error);
            }
            for i in 0..self.manifest.entries.len() {
                let entry = &self.manifest.entries[i];
                let expected = entry.size;
                let mut file = tokio::fs::OpenOptions::new().create_new(true).write(true).open(folder.path().join(&entry.name)).await?;
                for j in 0..entry.chunks.len() {
                    let (response, chunk) = self.open(i, j).await?;
                    let (bytes, digest) = transfer(response, &mut file, chunk.size).await?;
                    if bytes != chunk.size || digest != chunk.sha256 { return Err(invalid()); }
                }
                sync_export(&mut file, expected).await?;
            }
            // Do not retain signed URLs. The verified files are exported data, not backups.
            tokio::fs::write(folder.path().join("README.txt"), README).await?;
            Ok::<_, io::Error>(())
        };
        tokio::select! { result = job => result?, () = cancel.cancelled() => return Err(io::Error::new(io::ErrorKind::Interrupted,"Export cancelled")) }
        if cancel.is_cancelled() { return Err(io::ErrorKind::Interrupted.into()); }
        Ok((folder.keep(), files))
    }
}

// Discard the request error at the transport boundary. It contains a signed URL.
fn transport(_: reqwest::Error) -> io::Error { io::ErrorKind::ConnectionAborted.into() }

async fn transfer(mut response: reqwest::Response, file: &mut tokio::fs::File, max: u64) -> io::Result<(u64, String)> {
    let mut count = 0u64;
    let mut digest = Sha256::new();
    while let Some(bytes) = response.chunk().await.map_err(transport)? {
        count = count.checked_add(bytes.len() as u64).filter(|count| *count <= max).ok_or_else(invalid)?;
        digest.update(&bytes);
        file.write_all(&bytes).await?;
    }
    Ok((count, format!("{:x}", digest.finalize())))
}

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
    omissions: Option<(usize, String)>,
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

/// A checked export, ready to stream: its entries and the archive's exact length.
pub(super) struct Archive { source: Source, total: u64, mtime: u64 }
enum Source { Files(Download), Rebuilt(layers::Rebuilt) }

fn padded(size: u64) -> u64 { size.div_ceil(512) * 512 }

impl Archive {
    pub(super) fn prepare(download: Download) -> Self {
        let files = download.manifest.entries.iter().map(|entry| 512 + padded(entry.size)).sum::<u64>();
        let total = 512 + padded(README.len() as u64) + files + 1024;
        Self { source: Source::Files(download), total, mtime: kuvo_store::since_epoch().as_secs() }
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
        jobs.insert(rental.to_owned(), Job { run, state: State::Exporting, done: 0, total: 0, sent: None, omissions: None, path: None, cancel: CancellationToken::new() });
        drop(jobs);
        (self.told)();
        Some(Reserved { ending: Ending { exports: self.clone(), rental: rental.to_owned(), run, streaming: false } })
    }

    /// Index the final files before promising the client an archive length. A
    /// partial snapshot is never a successful stream, even on a local disconnect.
    pub(super) async fn prepare(&self, reserved: &mut Reserved, mut download: Download, home: &Path, space: Option<u64>) -> io::Result<Archive> {
        let fits = |size| if space.is_some_and(|free| free < size) { Err(io::Error::from(io::ErrorKind::StorageFull)) } else { Ok(()) };
        if download.manifest.layout.is_none() {
            let archive = Archive::prepare(download);
            fits(archive.total)?;
            return Ok(archive);
        }
        let ending = &mut reserved.ending;
        ending.streaming = true;
        let cancel = {
            let mut jobs = self.lock();
            let active = jobs.get_mut(&ending.rental).filter(|j| j.run == ending.run).ok_or_else(invalid)?;
            active.cancel.clone()
        };
        let mut told = Instant::now();
        let progress = |done, total| {
            if let Some(active) = self.lock().get_mut(&ending.rental).filter(|j| j.run == ending.run) {
                active.done = done;
                active.total = total;
            }
            if told.elapsed() >= Duration::from_millis(500) { told = Instant::now(); (self.told)(); }
        };
        let rebuilt = tokio::select! {
            result = download.rebuild(home, cancel.clone(), space, progress) => result?,
            () = cancel.cancelled() => return Err(invalid()),
        };
        fits(rebuilt.size)?;
        layers::room(home, rebuilt.size)?;
        self.lock().get_mut(&ending.rental).filter(|j| j.run == ending.run)
            .ok_or_else(invalid)?.omissions = rebuilt.omissions.clone();
        let total = rebuilt.size;
        Ok(Archive { source: Source::Rebuilt(rebuilt), total, mtime: 0 })
    }

    /// Streams `archive` as the reserved export, from its start.
    pub(super) fn stream(&self, reserved: Reserved, archive: Archive) -> impl Stream<Item = io::Result<Bytes>> + Send + 'static {
        let Reserved { mut ending } = reserved;
        ending.streaming = true;
        let (run, rental) = (ending.run, ending.rental.clone());
        let (cancel, downloaded) = match self.lock().get_mut(&rental).filter(|job| job.run == run) {
            Some(job) => { job.total = job.done + archive.total; (job.cancel.clone(), job.done) }
            // (Cancelled while it was being prepared: a stream that ends at once.)
            None => { let cancel = CancellationToken::new(); cancel.cancel(); (cancel, 0) }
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
            match archive.source {
                Source::Rebuilt(rebuilt) => {
                    use futures_util::StreamExt;
                    let mut data = std::pin::pin!(rebuilt.stream());
                    while let Some(part) = data.next().await {
                        if cancel.is_cancelled() { Err(invalid())?; }
                        let bytes = part?;
                        done += bytes.len() as u64;
                        yield bytes;
                        progress(downloaded + done, &mut told, false);
                    }
                }
                Source::Files(mut download) => {
                    let mtime = archive.mtime;
                    let readme = README.len() as u64;
                    yield header("README.txt", readme, mtime)?;
                    yield Bytes::from_static(README.as_bytes());
                    if padded(readme) > readme { yield Bytes::from(vec![0; (padded(readme) - readme) as usize]); }
                    done += 512 + padded(readme);
                    for i in 0..download.manifest.entries.len() {
                        let entry = &download.manifest.entries[i];
                        let size = entry.size;
                        let head = header(&entry.name, size, mtime)?;
                        done += head.len() as u64;
                        yield head;
                        for j in 0..entry.chunks.len() {
                            let opened = tokio::select! {
                                result = download.open(i, j) => result,
                                () = cancel.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "Export cancelled")),
                            };
                            let (mut response, chunk) = opened?;
                            let mut count = 0u64;
                            let mut digest = Sha256::new();
                            loop {
                                let part: io::Result<Option<Bytes>> = tokio::select! {
                                    part = response.chunk() => part.map_err(|_| invalid()),
                                    () = cancel.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "Export cancelled")),
                                };
                                let Some(part) = part? else { break };
                                count = count.checked_add(part.len() as u64).filter(|count| *count <= chunk.size).ok_or_else(invalid)?;
                                digest.update(&part);
                                done += part.len() as u64;
                                yield part;
                                progress(done, &mut told, false);
                            }
                            if count != chunk.size || format!("{:x}", digest.finalize()) != chunk.sha256 { Err(invalid())?; }
                        }
                        let pad = padded(size) - size;
                        if pad > 0 { done += pad; yield Bytes::from(vec![0; pad as usize]); }
                    }
                }
            }
            if done + 1024 != archive.total || cancel.is_cancelled() { Err(invalid())?; }
            // Every chunk checked out: only now the archive's end, and the client's save is checked
            // (marked first: a server stops reading once the length it said is sent, and a client
            // that missed the end says fewer bytes than that).
            if let Some(job) = exports.lock().get_mut(&rental).filter(|job| job.run == run) {
                job.state = State::Verifying;
                job.sent = Some(Instant::now());
                job.total = archive.total;
                job.done = job.total;
            }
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

/// Two sizes in the larger one's unit: "1.4 of 4.2 GB".
fn sizes(done: u64, total: u64) -> String {
    let (unit, scale) = [("GB", 1e9), ("MB", 1e6), ("KB", 1e3)].into_iter().find(|(_, scale)| total as f64 >= *scale).unwrap_or(("bytes", 1.0));
    if scale == 1.0 { return format!("{done} of {total} bytes"); }
    format!("{:.1} of {:.1} {unit}", done as f64 / scale, total as f64 / scale)
}

/// The words a client shows of an export, as it stands.
fn shown(job: &Job) -> Shown {
    let percent = if job.total == 0 { 0 } else { (job.done.saturating_mul(100) / job.total).min(100) };
    let (state, words, short) = match job.state {
        State::Exporting => (ShownState::Exporting, format!("Exporting… {}", sizes(job.done, job.total)), format!("Exporting… {percent}%")),
        State::Verifying => (ShownState::Verifying, "Verifying…".into(), "Verifying…".into()),
        State::Saved => if let Some((count, report)) = &job.omissions {
            let short = format!("{count} {} skipped", if *count == 1 { "file" } else { "files" });
            (ShownState::Saved, format!("Saved with {short}. See “{report}” in the archive."), short)
        } else {
            (ShownState::Saved, format!("✓ Saved ({}, verified)", size(job.total)), "Exported".into())
        },
        State::Failed => (ShownState::Failed, "The export stopped before it was done.".into(), "Export failed".into()),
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
        assert_eq!(exports.saved("sbx_1", 4000, None).map(|shown| shown.words).as_deref(), Some("The export stopped before it was done."), "fewer bytes than sent");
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
        assert_eq!(exports.shown("sbx_2").map(|shown| shown.words).as_deref(), Some("The export stopped before it was done."));
        assert!(exports.reserve("sbx_2").is_some(), "and can be tried again");
    }

    /// Object storage on this machine: each path's bytes, and how often each was asked for.
    async fn storage(files: Vec<(&'static str, Vec<u8>)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files: std::collections::HashMap<_, _> = files.into_iter().collect();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else { return };
                let files = files.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buffer = [0; 1024];
                    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = socket.read(&mut buffer).await else { return };
                        if n == 0 { return; }
                        request.extend_from_slice(&buffer[..n]);
                    }
                    let path = String::from_utf8_lossy(&request).split(' ').nth(1).unwrap_or_default().to_owned();
                    let reply = match files.get(path.as_str()) {
                        Some(bytes) => [format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", bytes.len()).into_bytes(), bytes.clone()].concat(),
                        None => b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec(),
                    };
                    let _ = socket.write_all(&reply).await;
                });
            }
        });
        base
    }

    fn digest(bytes: &[u8]) -> String { use sha2::Digest; format!("{:x}", sha2::Sha256::digest(bytes)) }

    /// A provider's export, as the account service passes it on: two files, the first in two chunks.
    fn manifest(base: &str, home: &[u8], notes: &[u8], tampered: bool) -> serde_json::Value {
        let half = home.len() / 2;
        let chunk = |path: &str, bytes: &[u8]| serde_json::json!({"size":bytes.len(),"sha256":digest(bytes),"url":format!("{base}{path}?sig=x")});
        let mut second = chunk("/c/2", &home[half..]);
        if tampered { second["sha256"] = digest(b"something else").into(); }
        serde_json::json!({"format":"chunks-v2","entries":[
            {"name":"home.tar","size":home.len(),"chunks":[chunk("/c/1", &home[..half]), second]},
            {"name":"notes.txt","size":notes.len(),"chunks":[chunk("/c/3", notes)]},
        ]})
    }

    fn download(manifest: serde_json::Value) -> super::Download {
        super::Download::new(manifest, || async { None }).expect("checked")
    }

    #[tokio::test]
    async fn expired_export_links_are_replaced_before_requesting_another_object() {
        let home = b"abcd";
        let base = storage(vec![("/c/1?sig=x", home[..2].to_vec())]).await;
        let mut stale = manifest(&format!("{base}/stale"), home, b"n", false);
        stale["expiresInSeconds"] = 1.into();
        let mut download = super::Download::new(stale, move || {
            let fresh = manifest(&base, home, b"n", false);
            async move { Some(fresh) }
        }).unwrap();
        download.received = Instant::now().checked_sub(std::time::Duration::from_secs(2)).unwrap();
        assert!(download.open(0, 0).await.is_ok(), "the stale link would return 404");
    }

    #[tokio::test]
    async fn a_providers_export_downloads_checked_into_its_files() {
        let (home, notes) = ((0..5000u32).flat_map(u32::to_le_bytes).collect::<Vec<u8>>(), b"remember the milk".to_vec());
        let half = home.len() / 2;
        let base = storage(vec![("/c/1?sig=x", home[..half].to_vec()), ("/c/2?sig=x", home[half..].to_vec()), ("/c/3?sig=x", notes.clone())]).await;
        let folder = tempfile::tempdir().unwrap();
        let (path, files) = download(manifest(&base, &home, &notes, false)).save(folder.path(), Default::default()).await.expect("downloaded");
        assert_eq!(files, 2);
        let mut names: Vec<_> = std::fs::read_dir(&path).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["README.txt", "home.tar", "notes.txt"]);
        assert_eq!(std::fs::read(path.join("home.tar")).unwrap(), home);
        assert_eq!(std::fs::read(path.join("notes.txt")).unwrap(), notes);
        let readme = std::fs::read_to_string(path.join("README.txt")).unwrap();
        assert!(!readme.to_lowercase().contains("boat") && readme.contains("Kuvo Sandbox"), "{readme}");

        // One chunk that isn't what the manifest says: no export at all, not part of one.
        let failed = download(manifest(&base, &home, &notes, true)).save(folder.path(), Default::default()).await;
        assert!(failed.is_err());
        assert_eq!(std::fs::read_dir(folder.path().join("exports")).unwrap().count(), 1, "only the first export's folder");
    }

    #[tokio::test]
    async fn a_providers_export_streams_as_one_checked_tar() {
        use futures_util::StreamExt;
        let (home, notes) = ((0..5000u32).flat_map(u32::to_le_bytes).collect::<Vec<u8>>(), b"remember the milk".to_vec());
        let half = home.len() / 2;
        let base = storage(vec![("/c/1?sig=x", home[..half].to_vec()), ("/c/2?sig=x", home[half..].to_vec()), ("/c/3?sig=x", notes.clone())]).await;
        let exports = Exports::new(|| {});

        let archive = super::Archive::prepare(download(manifest(&base, &home, &notes, false)));
        let total = archive.total();
        let mut stream = std::pin::pin!(exports.stream(exports.reserve("sbx_1").unwrap(), archive));
        let mut bytes = Vec::new();
        while let Some(part) = stream.next().await { bytes.extend(part.expect("every chunk checks out")); }
        assert_eq!(bytes.len() as u64, total);
        let mut files = Vec::new();
        for entry in tar::Archive::new(bytes.as_slice()).entries().unwrap() {
            let mut entry = entry.unwrap();
            let mut content = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut content).unwrap();
            files.push((entry.path().unwrap().to_string_lossy().into_owned(), content));
        }
        assert_eq!(files.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["README.txt", "home.tar", "notes.txt"]);
        assert_eq!((&files[1].1, &files[2].1), (&home, &notes));
        assert_eq!(exports.saved("sbx_1", total, None).map(|shown| shown.words.starts_with("✓ Saved")), Some(true));

        // A tampered chunk ends the stream with an error before the archive's end is sent.
        let archive = super::Archive::prepare(download(manifest(&base, &home, &notes, true)));
        let total = archive.total();
        // (Boxed, so dropping it ends it, as a server does with a body that failed.)
        let mut stream = Box::pin(exports.stream(exports.reserve("sbx_1").unwrap(), archive));
        let (mut sent, mut failed) = (0u64, false);
        while let Some(part) = stream.next().await {
            match part { Ok(part) => sent += part.len() as u64, Err(_) => { failed = true; break } }
        }
        assert!(failed && sent < total);
        drop(stream);
        assert_eq!(exports.shown("sbx_1").map(|shown| shown.words).as_deref(), Some("The export stopped before it was done."));
    }

    #[test]
    fn only_a_whole_chunks_v2_manifest_is_taken() {
        let base = "https://files.example";
        let good = manifest(base, b"0123456789", b"n", false);
        assert!(super::checked(good.clone()).is_ok());
        assert!(super::super::account_plans::EXPORT_TAIL.ends_with(&format!("format={}", super::MANIFEST_FORMAT)), "the box asks for the shape it reads");
        let changed = |change: &dyn Fn(&mut serde_json::Value)| { let mut manifest = good.clone(); change(&mut manifest); super::checked(manifest).is_err() };
        // The shape released boxes read (a provider's own snapshot), or another format.
        assert!(changed(&|m| *m = serde_json::json!({"snapshotId":"s","generation":0,"chunks":[],"inventory":null})));
        assert!(changed(&|m| m["format"] = "chunks-v1".into()));
        assert!(changed(&|m| m["entries"] = serde_json::json!([])));
        for name in ["../home.tar", "a/b", ".hidden", "home.", "README.txt", "readme.TXT", "NUL", "com1.tar", "", "notes.TXT"] {
            assert!(changed(&|m| m["entries"][0]["name"] = name.into()), "{name}");
        }
        assert!(!changed(&|m| m["entries"][0]["name"] = "generation-000000.tar.zst".into()));
        assert!(!changed(&|m| m["entries"][0]["name"] = "a".repeat(100).into()) && changed(&|m| m["entries"][0]["name"] = "a".repeat(101).into()), "it fits a tar header");
        assert!(changed(&|m| m["entries"][0]["size"] = 11.into()), "a size that isn't its chunks'");
        assert!(changed(&|m| m["entries"][0]["chunks"] = serde_json::json!([])));
        assert!(changed(&|m| m["entries"][1]["chunks"][0]["sha256"] = "A".repeat(64).into()));
        assert!(changed(&|m| m["entries"][1]["chunks"][0]["url"] = "http://files.example/3".into()));
        assert!(changed(&|m| m["entries"][1]["chunks"][0]["url"] = "https://user:pass@files.example/3".into()));
    }

    #[test]
    fn sizes_read_in_one_unit() {
        assert_eq!(sizes(1_400_000_000, 4_200_000_000), "1.4 of 4.2 GB");
        assert_eq!(size(4_200_000_000), "4.2 GB");
        assert_eq!(size(880_000_000), "880 MB");
        assert_eq!(size(512), "512 bytes");
    }
}

async fn sync_export(file: &mut tokio::fs::File, expected: u64) -> io::Result<()> {
    file.flush().await?;
    file.sync_all().await?;
    if file.metadata().await?.len() != expected { return Err(invalid()); }
    Ok(())
}

#[tokio::test]
async fn a_deferred_write_error_prevents_publication() {
    // The last write is buffered by Tokio. A sync of the descriptor alone can succeed.
    let staged = tempfile::NamedTempFile::new().unwrap();
    let mut file = tokio::fs::File::open(staged.path()).await.unwrap();
    let written = file.write_all(&[0; 1024]).await;
    assert!(written.is_err() || sync_export(&mut file, 1024).await.is_err());
}
