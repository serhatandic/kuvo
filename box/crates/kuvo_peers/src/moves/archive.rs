//! Gzip tar framing for move bundles. Installation belongs to the transfer
//! driver, after it verifies the manifest and the move's ownership.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use kuvo_store::files;
use kuvo_wire::keys::encode;
use sha2::{Digest, Sha256};
use tar::{Archive, Builder, Header};

use super::{
    manifest::{self, Manifest, SessionFile},
    session_files,
    transfer::MAX_BUNDLE_BYTES,
    wake_archive,
};

const MANIFEST: &str = "move.json";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("What came isn’t a move.")]
    Invalid,
    #[error("The move exceeds the bundle size limit.")]
    TooLarge,
    #[error("The move needs files beside its manifest.")]
    RequiresFiles,
    #[error(transparent)]
    Manifest(#[from] manifest::Error),
    #[error("Reading or writing the move archive: {0}")]
    Archive(#[from] io::Error),
}

/// Read the manifest without extracting any files or following archive links.
pub fn read_manifest(path: &Path) -> Result<Manifest, Error> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_BUNDLE_BYTES {
        return Err(Error::TooLarge);
    }
    let mut archive = Archive::new(GzDecoder::new(file));
    let mut manifest = None;
    let mut total = 0u64;
    for entry in archive.entries()? {
        let entry = entry?;
        let path = entry.path()?;
        // These are tar paths. A backslash must never become a separator when
        // the staged data goes to a Windows filesystem.
        if path
            .components()
            .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
            || entry.path_bytes().contains(&b'\\')
        {
            return Err(Error::Invalid);
        }
        total = total.saturating_add(entry.size());
        if total > MAX_BUNDLE_BYTES {
            return Err(Error::TooLarge);
        }
        if path == Path::new(MANIFEST) {
            if manifest.is_some() || !entry.header().entry_type().is_file() {
                return Err(Error::Invalid);
            }
            manifest = Some(Manifest::read_from(entry)?);
        }
    }
    manifest.ok_or(Error::Invalid)
}

/// Pack a move that carries its entire payload in the manifest, such as a
/// conversation without side files. Files require an attachment inventory.
pub fn write_manifest_only(path: &Path, manifest: &Manifest) -> Result<(), Error> {
    if needs_files(manifest) {
        return Err(Error::RequiresFiles);
    }
    write_chat(path, manifest, None, None, None).map(drop)
}

pub(super) fn write_chat(
    path: &Path,
    manifest: &Manifest,
    staged: Option<&Path>,
    wake: Option<&Path>,
    carry: Option<&Path>,
) -> Result<Option<String>, Error> {
    if manifest.folder.is_some() != wake.is_some() || manifest.lane.is_some() != carry.is_some() {
        return Err(Error::RequiresFiles);
    }
    let payloads = manifest.session_files.as_deref().unwrap_or_default();
    let bytes = manifest.encode()?;
    let mut content = payloads
        .iter()
        .map(|file| file.proof.size)
        .fold(bytes.len() as u64, u64::saturating_add);
    if content > MAX_BUNDLE_BYTES {
        return Err(Error::TooLarge);
    }
    let conversation = carry.map(plain_members).transpose()?.unwrap_or_default();
    for (_, _, bytes) in &conversation {
        content = content.saturating_add(*bytes);
    }
    if content > MAX_BUNDLE_BYTES {
        return Err(Error::TooLarge);
    }
    if let Some(wake) = wake {
        wake_archive::measure(wake, MAX_BUNDLE_BYTES - content).map_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                Error::TooLarge
            } else {
                Error::Archive(error)
            }
        })?;
    }
    let mut proof = None;
    files::write_generated(path, |file| {
        let mut archive = Builder::new(Contents::new(GzEncoder::new(file, Compression::default())));
        // Wake folders can contain holes. Even older receivers expect
        // regular entries, and the bundle limit counts their full length.
        archive.sparse(false);
        let mut header = Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o600);
        archive.append_data(&mut header, MANIFEST, bytes.as_slice())?;
        for file in payloads {
            let root = staged.ok_or_else(|| io::Error::other("No staged attachments"))?;
            let source = session_files::checked_path(root, &file.relative)?;
            let contents = files::open_payload(&source)?;
            let mut header = Header::new_gnu();
            header.set_size(file.proof.size);
            header.set_mode(0o600);
            archive.append_data(
                &mut header,
                format!("session-files/{}", file.relative),
                contents,
            )?;
        }
        for (relative, source, size) in &conversation {
            let mut header = Header::new_gnu();
            header.set_size(*size);
            header.set_mode(0o600);
            archive.append_data(
                &mut header,
                format!("carry/{relative}"),
                files::open_payload(source)?,
            )?;
        }
        if let Some((wake, name)) = wake.zip(manifest.folder.as_deref()) {
            if manifest.kind == super::Kind::Bot {
                proof = Some(bot_entries(&mut archive, wake, name)?);
            } else {
                archive.follow_symlinks(false);
                archive.append_dir_all(name, wake)?;
            }
        }
        archive.into_inner()?.out.finish()?;
        Ok(())
    })?;
    Ok(proof)
}

// Hash exactly the bot entries written to the tar, before compression. A separate
// scan at pack time could see a different file from the one we actually sent.
struct Contents<W> {
    out: W,
    proof: Option<Sha256>,
}

impl<W> Contents<W> {
    fn new(out: W) -> Self { Self { out, proof: None } }
}

impl<W: Write> Write for Contents<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.out.write(bytes)?;
        if let Some(proof) = &mut self.proof { proof.update(&bytes[..n]); }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> { self.out.flush() }
}

fn bot_entries<W: Write>(archive: &mut Builder<Contents<W>>, root: &Path, name: &str) -> io::Result<String> {
    archive.follow_symlinks(false);
    archive.sparse(false);
    archive.get_mut().proof = Some(Sha256::new());
    // A rename into trash preserves the tree, but read_dir order isn't stable.
    // Include empty directories, file modes and link targets as well as bytes.
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let path = root.join(&relative);
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            let mut names = fs::read_dir(&path)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            names.sort_unstable();
            pending.extend(names.into_iter().rev().map(|child| relative.join(child)));
        } else if !meta.is_file() && !meta.is_symlink() {
            return Err(io::Error::other("The bot’s folder changed. Check it and try again."));
        }
        archive.append_path_with_name(&path, Path::new(name).join(&relative))?;
    }
    Ok(encode(&archive.get_mut().proof.take().expect("hashing bot entries").finalize()))
}

pub(super) fn bot_proof(folder: &Path, name: &str) -> io::Result<String> {
    wake_archive::measure(folder, MAX_BUNDLE_BYTES)?;
    let mut archive = Builder::new(Contents::new(io::sink()));
    bot_entries(&mut archive, folder, name)
}

pub(super) fn bot_matches(folder: &Path, name: &str, proof: &str) -> io::Result<bool> {
    Ok(bot_proof(folder, name)? == proof)
}

pub(super) fn unpack_chat_files(
    path: &Path,
    stage: &Path,
    payloads: &[SessionFile],
    wake: Option<(&str, &Path)>,
    carry: Option<&Path>,
) -> Result<(), Error> {
    let mut wake = wake.map(|(label, path)| wake_archive::Staging::new(label, path));
    let mut expected: BTreeMap<_, _> = payloads
        .iter()
        .map(|file| (format!("session-files/{}", file.relative), file))
        .collect();
    let dirs = expected
        .keys()
        .flat_map(|path| path.match_indices('/').map(move |(end, _)| &path[..end]))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let mut carried = BTreeSet::new();
    let mut archive = Archive::new(GzDecoder::new(File::open(path)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let name = entry
            .path()?
            .to_str()
            .ok_or(Error::Invalid)?
            .trim_end_matches('/')
            .to_owned();
        let kind = entry.header().entry_type();
        if name == MANIFEST && kind.is_file() {
            continue;
        }
        if let Some(wake) = wake.as_mut()
            && wake.accept(&name, &mut entry)?
        {
            continue;
        }
        if let Some(root) = carry {
            if name == "carry" && kind.is_dir() && entry.size() == 0 {
                continue;
            }
            if let Some(relative) = name.strip_prefix("carry/") {
                let path = session_files::checked_path(root, relative)?;
                if !carried.insert(path.clone()) {
                    return Err(Error::Invalid);
                }
                if kind.is_dir() && entry.size() == 0 {
                    files::create_private_dirs(&path)?;
                } else if kind.is_file() {
                    files::write_generated_new(&path, |out| io::copy(&mut entry, out).map(|_| ()))?;
                } else {
                    return Err(Error::Invalid);
                }
                continue;
            }
        }
        if kind.is_dir() && entry.size() == 0 && dirs.contains(&name) {
            continue;
        }
        let file = expected.remove(&name).ok_or(Error::Invalid)?;
        if !kind.is_file() || entry.size() != file.proof.size {
            return Err(Error::Invalid);
        }
        let destination = session_files::checked_path(stage, &file.relative)?;
        let exact = entry.size();
        files::write_generated(&destination, |to| {
            let mut hash = Sha256::new();
            let mut buffer = vec![0; 64 * 1024];
            let mut copied = 0;
            loop {
                let length = entry.read(&mut buffer)?;
                if length == 0 {
                    break;
                }
                hash.update(&buffer[..length]);
                to.write_all(&buffer[..length])?;
                copied += length as u64;
            }
            if copied != exact || encode(&hash.finalize()) != file.proof.sha256 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "A session attachment did not match its receipt.",
                ));
            }
            Ok(())
        })?;
    }
    if carry.is_some_and(|root| !root.join("carry.json").is_file()) {
        return Err(Error::RequiresFiles);
    }
    if !expected.is_empty() {
        return Err(Error::RequiresFiles);
    }
    if let Some(wake) = wake {
        wake.seal()?;
    }
    Ok(())
}

fn needs_files(manifest: &Manifest) -> bool {
    manifest.folder.is_some()
        || manifest.lane.is_some()
        || manifest
            .session_files
            .as_ref()
            .is_some_and(|files| !files.is_empty())
}

/// Portable conversation members are private plain files only, unlike a wake folder.
fn plain_members(root: &Path) -> io::Result<Vec<(String, PathBuf, u64)>> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            for entry in fs::read_dir(&path)? {
                pending.push(entry?.path());
            }
        } else if meta.is_file() {
            let relative = path.strip_prefix(root).map_err(io::Error::other)?;
            let name = relative
                .iter()
                .map(|part| {
                    part.to_str()
                        .filter(|part| !part.contains(['\\', ':']))
                        .ok_or(io::ErrorKind::InvalidData)
                })
                .collect::<Result<Vec<_>, _>>()?
                .join("/");
            files.push((name, path, meta.len()));
        } else {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    files.sort_by(|a, b| {
        a.0.starts_with("trip-settings/").cmp(&b.0.starts_with("trip-settings/"))
            .then_with(|| a.0.cmp(&b.0))
    });
    Ok(files)
}
