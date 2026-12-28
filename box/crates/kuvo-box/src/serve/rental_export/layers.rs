//! The buyer alone opens each frame. Verify the transport digest as well as the
//! frame tag. Build an index over anonymous scratch space, never extract guest
//! paths on the host. Only the last version of a path goes in the final tar.
mod member;

use super::{Download, LIMIT, Seal, invalid};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::AeadInPlace};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use futures_util::{TryStreamExt, future::try_join_all};
use serde::{
    Deserialize,
    de::{MapAccess, Visitor},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::{io::StreamReader, sync::CancellationToken};
use zeroize::Zeroizing;

const FRAME_LIMIT: usize = 64 * 1024 * 1024 + 16;
const PARALLEL: usize = 3;
const BUFFER: usize = 128 * 1024;
const INDEX_LIMIT: usize = 256 * 1024 * 1024;
const ROOT: &str = "__system__/home/kuvo";

fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionAborted | io::ErrorKind::UnexpectedEof
    )
}

fn no_room() -> io::Error {
    io::Error::from(io::ErrorKind::StorageFull)
}
pub(super) fn room(home: &Path, needed: u64) -> io::Result<()> {
    if kuvo_os::platform::available_space(home)? < needed {
        return Err(no_room());
    }
    Ok(())
}

impl Seal {
    pub(super) fn cipher(&self) -> io::Result<Aes256Gcm> {
        if !(1..=128).contains(&self.snapshot_id.len())
            || !self
                .snapshot_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || self.key.len() != 44
        {
            return Err(invalid());
        }
        let key = Zeroizing::new(
            STANDARD
                .decode(self.key.as_bytes())
                .map_err(|_| invalid())?,
        );
        Aes256Gcm::new_from_slice(&key).map_err(|_| invalid())
    }
}

/// A storage object can contain multiple envelopes. Only allocate a bounded
/// frame after checking its declared length against the remaining object.
async fn open_frames(
    response: reqwest::Response,
    seal: &Seal,
    size: u64,
    out: &mut tokio::fs::File,
) -> io::Result<String> {
    let mut input = StreamReader::new(response.bytes_stream().map_err(super::transport));
    let mut digest = Sha256::new();
    let mut remaining = size;
    while remaining > 0 {
        let mut header = [0u8; 23];
        input.read_exact(&mut header).await?;
        let length = u32::from_le_bytes(header[7..11].try_into().map_err(|_| invalid())?) as usize;
        if &header[..7] != b"ASCENC1" || !(17..=FRAME_LIMIT).contains(&length) {
            return Err(invalid());
        }
        remaining = remaining
            .checked_sub((header.len() + length) as u64)
            .ok_or_else(invalid)?;
        let mut data = vec![0; length];
        input.read_exact(&mut data).await?;
        let cipher = seal.cipher()?;
        let aad = format!("snapshot-frame:{}", seal.snapshot_id);
        let (next, bytes) = tokio::task::spawn_blocking(move || {
            digest.update(header);
            digest.update(&data);
            cipher
                .decrypt_in_place(Nonce::from_slice(&header[11..]), aad.as_bytes(), &mut data)
                .map_err(|_| invalid())?;
            Ok::<_, io::Error>((digest, data))
        })
        .await
        .map_err(|_| invalid())??;
        digest = next;
        out.write_all(&bytes).await?;
    }
    if input.read(&mut [0u8]).await? != 0 {
        return Err(invalid());
    }
    Ok(format!("{:x}", digest.finalize()))
}

impl Download {
    pub(super) fn wire_size(&self) -> u64 {
        self.manifest.entries.iter().map(|e| e.size).sum()
    }

    async fn inventory(&mut self, home: &Path) -> io::Result<Inventory> {
        let mut input = tempfile::tempfile_in(home)?;
        let mut response = self.object(None).await?;
        let mut file = tokio::fs::File::from_std(input);
        let mut len = 0;
        while let Some(part) = response.chunk().await.map_err(super::transport)? {
            len += part.len();
            if len > INDEX_LIMIT {
                return Err(invalid());
            }
            file.write_all(&part).await?;
        }
        file.flush().await?;
        input = file.into_std().await;
        tokio::task::spawn_blocking(move || {
            input.rewind()?;
            let mut decoder = zstd::stream::read::Decoder::new(input)?;
            decoder.window_log_max(27)?;
            let mut reader = io::BufReader::new(decoder.take(INDEX_LIMIT as u64 + 1));
            let inventory: Inventory =
                serde_json::from_reader(&mut reader).map_err(|_| invalid())?;
            if reader.get_ref().limit() == 0 || inventory.files.is_empty() {
                return Err(invalid());
            }
            Ok(inventory)
        })
        .await
        .map_err(|_| invalid())?
    }

    async fn chunk(&self, home: &Path, i: usize, j: usize) -> io::Result<Option<File>> {
        let Some(response) = self.request(Some((i, j))).await? else {
            return Ok(None);
        };
        let mut file = tokio::fs::File::from_std(tempfile::tempfile_in(home)?);
        let entry = &self.manifest.entries[i];
        let chunk = &entry.chunks[j];
        let digest = match &entry.seal {
            Some(seal) => open_frames(response, seal, chunk.size, &mut file).await?,
            None => {
                let (bytes, digest) = super::transfer(response, &mut file, chunk.size).await?;
                if bytes != chunk.size {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                digest
            }
        };
        if digest != chunk.sha256 {
            return Err(invalid());
        }
        file.flush().await?;
        Ok(Some(file.into_std().await))
    }

    // A failed transfer drops its anonymous file, including any complete
    // frames. Never retry a failed digest or tag.
    async fn fetch(&self, home: &Path, i: usize, j: usize) -> io::Result<Option<File>> {
        let failed = |_: &io::Error| {
            eprintln!("Sandbox export failed downloading or verifying layer {i} chunk {j}")
        };
        match self.chunk(home, i, j).await.inspect_err(failed) {
            Err(error) if retryable(&error) => self.chunk(home, i, j).await.inspect_err(failed),
            result => result,
        }
    }

    // Download at most PARALLEL bodies at a time. Join in manifest order,
    // keeping completed parts even if a sibling needs fresh links.
    async fn layer(
        &mut self,
        home: &Path,
        i: usize,
        mut progress: impl FnMut(u64),
    ) -> io::Result<File> {
        let count = self.manifest.entries[i].chunks.len();
        let mut layer = None;
        for first in (0..count).step_by(PARALLEL) {
            let range = first..(first + PARALLEL).min(count);
            let expired = self.expired();
            if expired {
                self.renew().await?;
            }
            let mut parts = try_join_all(range.clone().map(|j| self.fetch(home, i, j))).await?;
            if !expired && parts.iter().any(Option::is_none) {
                self.renew().await?;
                for (j, part) in range.clone().zip(&mut parts) {
                    if part.is_none() {
                        *part = self.fetch(home, i, j).await?;
                    }
                }
            }
            let parts = parts
                .into_iter()
                .collect::<Option<Vec<_>>>()
                .ok_or_else(invalid)?;
            layer = Some(
                tokio::task::spawn_blocking(move || {
                    let mut parts = parts.into_iter();
                    let mut output = layer.or_else(|| parts.next()).ok_or_else(invalid)?;
                    for mut part in parts {
                        let len = part.stream_position()?;
                        part.rewind()?;
                        if io::copy(&mut part, &mut output)? != len {
                            return Err(invalid());
                        }
                    }
                    Ok::<_, io::Error>(output)
                })
                .await
                .map_err(|_| invalid())??,
            );
            progress(
                self.manifest.entries[i].chunks[range]
                    .iter()
                    .map(|c| c.size)
                    .sum(),
            );
        }
        layer.ok_or_else(invalid)
    }

    pub(super) async fn rebuild(
        &mut self,
        home: &Path,
        cancel: CancellationToken,
        space: Option<u64>,
        mut progress: impl FnMut(u64, u64),
    ) -> io::Result<Rebuilt> {
        let failed =
            |_: &io::Error| eprintln!("Sandbox export failed downloading or reading the inventory");
        let inventory = match self.inventory(home).await.inspect_err(failed) {
            Err(error) if retryable(&error) => self.inventory(home).await.inspect_err(failed)?,
            result => result?,
        };
        let expected = self.manifest.inventory.as_ref().ok_or_else(invalid)?;
        if inventory
            .generation
            .is_some_and(|n| n != self.manifest.entries.len() - 1)
            || inventory
                .snapshot_id
                .is_some_and(|id| id != expected.snapshot_id)
        {
            eprintln!("Sandbox export inventory belongs to another snapshot");
            return Err(invalid());
        }
        let mut needed = 1024u64;
        let sources: std::collections::BTreeSet<_> = self
            .manifest
            .entries
            .iter()
            .filter_map(|e| e.source_id.as_deref())
            .collect();
        for (path, item) in &inventory.files {
            if !sources.contains(item.snapshot_id.as_str()) {
                eprintln!("Sandbox export inventory names an unavailable layer");
                return Err(invalid());
            }
            if path.ancestors().skip(1).any(|p| {
                inventory
                    .files
                    .get(p)
                    .is_some_and(|i| i.kind != Kind::Directory)
            }) {
                eprintln!("Sandbox export inventory has conflicting paths");
                return Err(invalid());
            }
            needed = needed
                .checked_add(item.size.unwrap_or(0))
                .filter(|n| *n <= LIMIT)
                .ok_or_else(invalid)?;
            needed = super::padded(needed) + 512;
            let len = path.as_os_str().len() as u64;
            if len > 100 {
                needed += 512 + super::padded(len + 1);
            }
        }
        if needed > LIMIT || space.is_some_and(|free| free < needed) {
            return Err(no_room());
        }
        let largest = self
            .manifest
            .entries
            .iter()
            // Reuse the first part as the layer. Only the part being
            // appended occupies space twice, even for concurrent fetches.
            .map(|e| e.size + e.chunks.iter().skip(1).map(|c| c.size).max().unwrap_or(0))
            .max()
            .unwrap_or(0);
        // The anonymous archive and either the largest layer or a local
        // destination copy can coexist. Recheck exact sizes before publishing.
        room(home, needed + largest.max(needed))?;
        let total = self.wire_size() + needed;
        progress(0, total);
        let mut index = Index {
            archive: tar::Builder::new(io::BufWriter::with_capacity(
                BUFFER,
                tempfile::tempfile_in(home)?,
            )),
            wanted: inventory.files,
            seen: BTreeSet::new(),
            skipped: BTreeSet::new(),
        };
        let mut done = 0;
        for i in 0..self.manifest.entries.len() {
            let mut input = self
                .layer(home, i, |n| {
                    done += n;
                    progress(done, total);
                })
                .await
                .inspect_err(|_| eprintln!("Sandbox export failed fetching layer {i}"))?;
            // Dropping a blocking task's handle does not stop it. A buyer
            // disconnect must stop expanding holes even during preparation.
            let stop = cancel.child_token();
            let _cancel_on_drop = stop.clone().drop_guard();
            let source = self.manifest.entries[i]
                .source_id
                .clone()
                .ok_or_else(invalid)?;
            index = tokio::task::spawn_blocking(move || {
                input.rewind()?;
                index
                    .add(input, &source, &stop)
                    .inspect_err(|_| eprintln!("Sandbox export failed reading layer {i}"))?;
                Ok::<_, io::Error>(index)
            })
            .await
            .map_err(|_| invalid())??;
        }
        tokio::task::spawn_blocking(move || index.finish())
            .await
            .map_err(|_| invalid())?
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Inventory {
    generation: Option<usize>,
    snapshot_id: Option<String>,
    #[serde(deserialize_with = "home_files")]
    files: BTreeMap<PathBuf, Item>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    snapshot_id: String,
    kind: Kind,
    target: Option<String>,
    size: Option<u64>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[serde(alias = "regular")]
    File,
    #[serde(alias = "dir")]
    Directory,
    #[serde(alias = "link")]
    Symlink,
    Hardlink,
    #[serde(other)]
    Other,
}

/// Parse the final inventory one row at a time. The provider's own home,
/// credentials and system state are outside ROOT. Never extract a guest path.
fn home_files<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<PathBuf, Item>, D::Error> {
    struct Files;
    impl<'de> Visitor<'de> for Files {
        type Value = BTreeMap<PathBuf, Item>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("the final file list")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut files = BTreeMap::new();
            let mut cost = 0;
            while let Some(name) = map.next_key::<String>()? {
                let Some(path) = relative(Path::new(&name)).map_err(serde::de::Error::custom)?
                else {
                    map.next_value::<serde::de::IgnoredAny>()?;
                    continue;
                };
                let item = map.next_value::<Item>()?;
                cost += 128 + name.len() + item.snapshot_id.len();
                if cost > INDEX_LIMIT || files.insert(path, item).is_some() {
                    return Err(serde::de::Error::custom("invalid file list"));
                }
            }
            Ok(files)
        }
    }
    d.deserialize_map(Files)
}

fn relative(name: &Path) -> io::Result<Option<PathBuf>> {
    let path = name.strip_prefix(".").unwrap_or(name);
    let Ok(path) = path.strip_prefix(ROOT) else {
        return Ok(None);
    };
    if path.as_os_str().is_empty() {
        return Ok(None);
    }
    if path.as_os_str().len() > 16384
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid());
    }
    Ok(Some(path.to_path_buf()))
}

struct Index {
    archive: tar::Builder<io::BufWriter<File>>,
    wanted: BTreeMap<PathBuf, Item>,
    seen: BTreeSet<PathBuf>,
    skipped: BTreeSet<PathBuf>,
}

// Absolute guest links must still resolve inside the home after extraction
// anywhere. Use tar separators even when the buyer runs Windows.
fn exported_link(path: &Path, target: PathBuf) -> Option<PathBuf> {
    let link = if let Ok(rest) = target.strip_prefix("/home/kuvo") {
        let mut relative = "../".repeat(path.parent()?.components().count());
        relative.push_str(if rest.as_os_str().is_empty() {
            "."
        } else {
            rest.to_str()?
        });
        PathBuf::from(relative)
    } else {
        target
    };
    inside(path, &link).then_some(link)
}

fn inside(path: &Path, target: &Path) -> bool {
    if target.as_os_str().is_empty() || target.to_string_lossy().contains(['\\', ':']) {
        return false;
    }
    let mut depth = path.components().count() - 1;
    for part in target.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => (),
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

fn header(entry: &tar::Header, size: u64) -> io::Result<tar::Header> {
    let mut out = tar::Header::new_gnu();
    out.set_mode(entry.mode()? & 0o777);
    out.set_mtime(entry.mtime()?);
    out.set_size(size);
    out.set_entry_type(entry.entry_type());
    Ok(out)
}

impl Index {
    /// Only the precise version named by the final inventory may survive.
    /// Keep its row to detect ambiguous duplicates even after writing it.
    fn add(&mut self, mut input: File, source: &str, cancel: &CancellationToken) -> io::Result<()> {
        let mut links = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
        member::walk(&input, cancel, |path, entry| {
            let Some(item) = self.wanted.get(&path).filter(|i| i.snapshot_id == source) else {
                return Ok(());
            };
            if !self.seen.insert(path.clone()) {
                return Err(invalid());
            }
            let Some(entry) = entry else {
                self.skipped.insert(path);
                return Ok(());
            };
            let kind = entry.header.entry_type();
            let size = entry.header.size()?;
            let mut out = header(&entry.header, size)?;
            let link = entry.link.filter(|name| {
                item.target
                    .as_deref()
                    .is_none_or(|t| Path::new(t) == name.as_path())
            });
            if kind.is_hard_link()
                && size == 0
                && matches!(item.kind, Kind::Hardlink | Kind::File)
                && let Some(link) = link.as_deref().and_then(|n| relative(n).ok().flatten())
            {
                links.entry(link).or_default().push(path);
            } else if kind.is_symlink()
                && size == 0
                && item.kind == Kind::Symlink
                && let Some(link) = link.and_then(|target| exported_link(&path, target))
            {
                self.archive.append_link(&mut out, path, link)?;
            } else if (kind.is_file() && item.kind == Kind::File && item.size == Some(size))
                || (kind.is_dir() && item.kind == Kind::Directory && size == 0)
            {
                self.archive.append_data(&mut out, path, entry.contents)?;
            } else {
                self.skipped.insert(path);
            }
            Ok(())
        })?;

        // A hard link's bytes belong to THIS layer, even if its original name
        // was deleted or reused. Replay through the same sparse reader.
        if links.is_empty() {
            return Ok(());
        }
        input.rewind()?;
        member::walk(&input, cancel, |path, entry| {
            let Some(names) = links.get_mut(&path) else {
                return Ok(());
            };
            if names.is_empty() {
                return Err(invalid());
            }
            let Some(entry) = entry else {
                self.skipped.extend(names.drain(..));
                return Ok(());
            };
            let size = entry.header.size()?;
            let mut restored: Option<PathBuf> = None;
            for name in names.drain(..) {
                // The logical size in the inventory is also the space reserved
                // before download. A packed byte count cannot buy more output.
                if !entry.header.entry_type().is_file() || self.wanted[&name].size != Some(size) {
                    self.skipped.insert(name);
                } else if let Some(first) = &restored {
                    let mut out = header(&entry.header, 0)?;
                    out.set_entry_type(tar::EntryType::Link);
                    self.archive.append_link(&mut out, name, first)?;
                } else {
                    let mut out = header(&entry.header, size)?;
                    self.archive
                        .append_data(&mut out, &name, &mut *entry.contents)?;
                    restored = Some(name);
                }
            }
            Ok(())
        })?;
        self.skipped.extend(links.into_values().flatten());
        Ok(())
    }

    fn finish(mut self) -> io::Result<Rebuilt> {
        for (name, item) in &self.wanted {
            if item.kind == Kind::Other || !self.seen.contains(name) {
                self.skipped.insert(name.clone());
            }
        }
        let omissions = if self.skipped.is_empty() {
            None
        } else {
            let taken: BTreeSet<_> = self
                .wanted
                .keys()
                .filter_map(|p| p.iter().next())
                .map(|n| n.to_ascii_lowercase())
                .collect();
            let mut name = "Kuvo skipped files.txt".to_string();
            let mut i = 1;
            while taken.contains(std::ffi::OsStr::new(&name.to_ascii_lowercase())) {
                i += 1;
                name = format!("Kuvo skipped files ({i}).txt");
            }
            // Escape newlines so one name cannot masquerade as several.
            let count = self.skipped.len();
            eprintln!("Sandbox export skipped {count} files");
            // The note lists every omission. Only missing file contents
            // warrant a warning on the saved export.
            let mut missing = 0;
            let mut report = format!(
                "Kuvo skipped {count} {} in this export.\n",
                if count == 1 { "file" } else { "files" }
            );
            for path in self.skipped {
                let item = &self.wanted[&path];
                if matches!(item.kind, Kind::File | Kind::Hardlink) && item.size != Some(0) {
                    missing += 1;
                }
                report.push_str(
                    &serde_json::to_string(&path.to_string_lossy()).map_err(|_| invalid())?,
                );
                report.push('\n');
            }
            let mut out = tar::Header::new_gnu();
            out.set_mode(0o600);
            out.set_size(report.len() as u64);
            self.archive
                .append_data(&mut out, &name, report.as_bytes())?;
            (missing > 0).then_some((missing, name))
        };
        let mut writer = self.archive.into_inner()?;
        writer.flush()?;
        let mut file = writer.into_inner().map_err(|_| invalid())?;
        let size = file.stream_position()?;
        if !(1024..=LIMIT).contains(&size) {
            return Err(invalid());
        }
        file.rewind()?;
        Ok(Rebuilt {
            size,
            file,
            omissions,
        })
    }
}

pub(super) struct Rebuilt {
    pub(super) omissions: Option<(usize, String)>,
    pub(super) size: u64,
    file: File,
}

impl Rebuilt {
    /// Body only. The caller releases the final two blocks after the last read.
    pub(super) fn stream(self) -> impl futures_core::Stream<Item = io::Result<Bytes>> + Send {
        async_stream::try_stream! {
            let mut file = tokio::fs::File::from_std(self.file);
            let mut left = self.size - 1024;
            while left > 0 {
                let mut bytes = vec![0; left.min(BUFFER as u64) as usize];
                file.read_exact(&mut bytes).await?;
                left -= bytes.len() as u64;
                yield Bytes::from(bytes);
            }
        }
    }
}
