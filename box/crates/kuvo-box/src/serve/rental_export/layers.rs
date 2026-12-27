//! The buyer alone opens each frame. Verify the transport digest as well as the
//! frame tag. Build an index over anonymous scratch space, never extract guest
//! paths on the host. Only the last version of a path goes in the final tar.
use super::{Download, LIMIT, Seal, invalid};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::AeadInPlace};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use futures_util::TryStreamExt;
use serde::{
    Deserialize,
    de::{MapAccess, Visitor},
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::{io::StreamReader, sync::CancellationToken};
use zeroize::Zeroizing;

const FRAME_LIMIT: usize = 64 * 1024 * 1024 + 16;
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

    async fn chunk(&mut self, i: usize, j: usize, layer: &mut tokio::fs::File) -> io::Result<u64> {
        let response = self.open(i, j).await?.0;
        let entry = &self.manifest.entries[i];
        let chunk = &entry.chunks[j];
        let digest = match &entry.seal {
            Some(seal) => open_frames(response, seal, chunk.size, layer).await?,
            None => {
                let (bytes, digest) = super::transfer(response, layer, chunk.size).await?;
                if bytes != chunk.size {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                digest
            }
        };
        if digest != chunk.sha256 {
            return Err(invalid());
        }
        Ok(chunk.size)
    }

    /// A request may fail after one or more complete frames. On transport
    /// failure rewind this chunk alone. Never retry an authentication failure.
    async fn write_chunk(
        &mut self,
        i: usize,
        j: usize,
        layer: &mut tokio::fs::File,
    ) -> io::Result<u64> {
        let offset = layer.stream_position().await?;
        let failed = |_: &io::Error| {
            eprintln!("Sandbox export failed downloading or verifying layer {i} chunk {j}")
        };
        match self.chunk(i, j, layer).await.inspect_err(failed) {
            Err(error) if retryable(&error) => {
                layer.flush().await?;
                layer.set_len(offset).await?;
                layer.seek(io::SeekFrom::Start(offset)).await?;
                self.chunk(i, j, layer).await.inspect_err(failed)
            }
            result => result,
        }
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
            .map(|e| e.size)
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
        };
        let mut done = 0;
        for i in 0..self.manifest.entries.len() {
            let mut layer = tokio::fs::File::from_std(tempfile::tempfile_in(home)?);
            for j in 0..self.manifest.entries[i].chunks.len() {
                done += self.write_chunk(i, j, &mut layer).await?;
                progress(done, total);
            }
            layer.flush().await?;
            layer.rewind().await?;
            let input = layer.into_std().await;
            let stop = cancel.clone();
            let source = self.manifest.entries[i]
                .source_id
                .clone()
                .ok_or_else(invalid)?;
            index = tokio::task::spawn_blocking(move || {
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
struct Inventory {
    #[serde(deserialize_with = "home_files")]
    files: BTreeMap<PathBuf, Item>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    snapshot_id: String,
    kind: Kind,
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
}

impl Index {
    /// Only the precise version named by the final inventory may survive.
    /// Deletions and the old names of renamed files have no inventory row.
    fn add(&mut self, input: File, source: &str, cancel: &CancellationToken) -> io::Result<()> {
        let mut decoder = zstd::stream::read::Decoder::new(input)?;
        decoder.window_log_max(27)?;
        let mut archive = tar::Archive::new(decoder.take(LIMIT + 1));
        // A hard link is only restorable when its target is also a retained
        // regular file of this exact generation and has already been written.
        let mut written = BTreeMap::new();
        for entry in archive.entries()? {
            if cancel.is_cancelled() {
                return Err(invalid());
            }
            let mut entry = entry?;
            let Some(path) = relative(&entry.path()?)? else {
                continue;
            };
            let Some(item) = self.wanted.get(&path).filter(|i| i.snapshot_id == source) else {
                continue;
            };
            let kind = entry.header().entry_type();
            let size = entry.size();
            let mut header = tar::Header::new_gnu();
            header.set_mode(entry.header().mode()? & 0o777);
            header.set_mtime(entry.header().mtime()?);
            header.set_size(size);
            header.set_entry_type(kind);
            if kind.is_symlink() || kind.is_hard_link() {
                let target = entry.link_name()?.ok_or_else(invalid)?;
                if size != 0 || target.as_os_str().is_empty() {
                    return Err(invalid());
                }
                let link = if kind.is_hard_link() {
                    let link = relative(&target)?.ok_or_else(invalid)?;
                    if !matches!(item.kind, Kind::Hardlink | Kind::File)
                        || written
                            .get(&link)
                            .is_none_or(|size| item.size.is_some_and(|n| n != *size))
                    {
                        return Err(invalid());
                    }
                    link
                } else {
                    if item.kind != Kind::Symlink {
                        return Err(invalid());
                    }
                    target.into_owned()
                };
                self.archive.append_link(&mut header, &path, link)?;
            } else if kind.is_file() || kind.is_dir() {
                if kind.is_file() {
                    if item.kind != Kind::File || item.size != Some(size) {
                        return Err(invalid());
                    }
                    written.insert(path.clone(), size);
                } else if item.kind != Kind::Directory || size != 0 {
                    return Err(invalid());
                }
                self.archive.append_data(&mut header, &path, &mut entry)?;
            } else {
                return Err(invalid());
            }
            self.wanted.remove(&path);
        }
        let mut tail = archive.into_inner();
        let mut buf = vec![0; BUFFER];
        loop {
            let n = tail.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if buf[..n].iter().any(|b| *b != 0) {
                return Err(invalid());
            }
        }
        if tail.limit() == 0 {
            return Err(invalid());
        }
        Ok(())
    }

    fn finish(self) -> io::Result<Rebuilt> {
        if !self.wanted.is_empty() {
            eprintln!("Sandbox export could not find every final file in its listed layer");
            return Err(invalid());
        }
        let mut writer = self.archive.into_inner()?;
        writer.flush()?;
        let mut file = writer.into_inner().map_err(|_| invalid())?;
        let size = file.stream_position()?;
        if !(1024..=LIMIT).contains(&size) {
            return Err(invalid());
        }
        file.rewind()?;
        Ok(Rebuilt { size, file })
    }
}

pub(super) struct Rebuilt {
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
