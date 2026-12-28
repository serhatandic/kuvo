//! A project packed to be copied to another of your computers, and unpacked there.
//!
//! A pack is one gzipped tar: `manifest.json`, a git bundle of the commits the other computer
//! hasn't got (`bundle`, none when it has them all), and under `files/` each working file that's
//! changed from its commit (edited, added, not yet committed) and differs from what the other
//! computer already has of it. Nothing git ignores goes, nor build and cache folders, nor
//! `.env`-style files unless the project says they may (`copyEnv`). Its name is its own SHA-256,
//! and it's kept a day for the computer that asked for it, to be pulled a chunk at a time and
//! pulled on from where it stopped.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    live::{self, Aside, NotApplied, as_committed, behind_link, git_writing, open_files, put_new},
    source,
};
use crate::work::projects::git;
use kuvo_services::git::safe;

/// Folders that are made again by building, or kept as caches: never copied, whatever git says.
pub(super) const SKIPPED: [&str; 16] = [
    "node_modules", "target", "build", "dist", ".venv", "venv", "__pycache__", ".cache", ".next",
    ".nuxt", ".gradle", ".turbo", ".parcel-cache", ".pytest_cache", ".mypy_cache", "DerivedData",
];
/// What a working file is when it's gone (deleted from its commit).
pub const DELETED: &str = "deleted";
/// What a committed file is when it's been made a link: never packed.
const LINK: &str = "link";
/// The transfer and its contents each have this budget.
const MOST: u64 = 4 << 30;
const MAX_MANIFEST: u64 = 32 << 20;
pub(super) const MAX_ENTRIES: usize = 250_000;
const MAX_NAME: u64 = 32 * 1024;

pub(super) fn too_big() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "A project copy can be up to 4 GiB before and after compression. Move large files out of the project or copy a smaller folder, then try again.")
}

pub(super) fn too_many() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "A project copy can have up to 250,000 entries and a 32 MiB file list. Copy a smaller folder or leave out generated files, then try again.")
}

fn path_too_long() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "A path in a project copy can use up to 32 KiB. Shorten the file or folder name, then try again.")
}

fn no_room() -> io::Error {
    io::Error::new(io::ErrorKind::StorageFull, "There isn’t enough room here to bring the project back. Free up disk space here, then try again. Your work is still on the other computer.")
}

/// Only a locally requested return can use the space available here. Neither the
/// size in an answer nor any field in a pack chooses the receiving budget.
#[derive(Clone, Copy, Default)]
pub(super) enum Budget {
    #[default]
    Copy,
    Return(u64),
}

impl Budget {
    pub(super) fn returning(folder: &Path) -> io::Result<Self> {
        let room = kuvo_os::platform::available_space(folder)?;
        // Leave room for the rest of Kuvo while temporary files are present.
        Ok(Self::Return(room.saturating_sub(64 << 20)))
    }

    pub(super) fn check(self, bytes: u64) -> io::Result<()> {
        match self {
            Self::Copy if bytes > MOST => Err(too_big()),
            Self::Return(room) if bytes > room => Err(no_room()),
            _ => Ok(()),
        }
    }

    fn stream(self) -> u64 {
        match self {
            Self::Copy => MOST + MAX_ENTRIES as u64 * 1024,
            // Every entry, even an empty one, costs at least a 512-byte tar header.
            Self::Return(room) => room,
        }
    }
}

#[derive(Default)]
struct Contents {
    budget: Budget,
    entries: usize,
    bytes: u64,
}

impl Contents {
    fn add(&mut self, size: u64, manifest: bool) -> io::Result<()> {
        if matches!(self.budget, Budget::Copy) && (self.entries >= MAX_ENTRIES || (manifest && size > MAX_MANIFEST)) {
            return Err(too_many());
        }
        let total = self.bytes.checked_add(size).ok_or_else(too_big)?;
        self.budget.check(total)?;
        self.bytes = total;
        self.entries += 1;
        Ok(())
    }
}
/// How long a pack is kept for the computer that asked for it.
const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// git bundling or cloning a big repository.
pub(super) const GIT_FOR: Duration = Duration::from_secs(15 * 60);

/// Whether a folder of this name is never copied.
pub fn skipped(name: &str) -> bool {
    SKIPPED.contains(&name)
}

/// What the computer that asks has already: the commit and the working files it was last given.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    #[serde(default)]
    pub have: Option<String>,
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// The project itself was obtained directly from its remote.
    #[serde(default)]
    pub env_only: bool,
}

impl Ask {
    /// What `placed` left here. A file that's gone isn't one this computer has.
    pub fn after(placed: Option<&super::model::Placed>, env_only: bool) -> Self {
        let Some(placed) = placed else { return Self::default() };
        let files = placed.files.iter().filter(|(_, digest)| *digest != DELETED).map(|(path, digest)| (path.clone(), digest.clone())).collect();
        Self { have: placed.head.clone(), files, env_only }
    }
}

/// One working file in a pack: its digest ([`DELETED`] when it's gone), and whether its bytes
/// are in this pack (else the computer asking has them already).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub digest: String,
    #[serde(default)]
    pub sent: bool,
    #[serde(default)]
    pub exec: bool,
    /// A `.env`-style file the project lets go with it.
    #[serde(default)]
    pub env: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format_version: u32,
    pub git: bool,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub remote: Option<String>,
    pub bundle: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trip: Option<super::trip::Changes>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    pub original: Option<super::trip::Earlier>,
    /// Each [`DELETED`] file is one deleted there. Older computers say it too of a file they were
    /// told of that's again as its commit has it.
    #[serde(default)]
    pub deletions: bool,
    pub files: BTreeMap<String, Entry>,
}

/// A pack made: its name (its SHA-256) and size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Built {
    pub id: String,
    #[serde(deserialize_with = "pack_size")]
    pub size: u64,
}

fn pack_size<'de, D: serde::Deserializer<'de>>(input: D) -> Result<u64, D::Error> {
    let size = u64::deserialize(input)?;
    if size > MOST {
        return Err(serde::de::Error::custom(too_big()));
    }
    Ok(size)
}

impl Built {
    pub(super) fn offered(pack: &serde_json::Value, budget: Budget) -> io::Result<Self> {
        let (Some(id), Some(size)) = (pack["id"].as_str(), pack["size"].as_u64()) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "The other computer's answer wasn't a pack."));
        };
        let built = Self { id: id.into(), size };
        built.check(budget)?;
        Ok(built)
    }

    pub(super) fn check(&self, budget: Budget) -> io::Result<()> {
        budget.check(self.size)?;
        if !valid_id(&self.id) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid copy ID."));
        }
        Ok(())
    }
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn packs(home: &Path) -> PathBuf { home.join("box/packs") }

pub fn pack_path(home: &Path, id: &str) -> PathBuf { packs(home).join(format!("{id}.tgz")) }

pub(super) fn owner_path(home: &Path, id: &str) -> PathBuf { packs(home).join(format!("{id}.for")) }

/// A relative path git or a pack may name, never out of its folder or into `.git`.
pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with("./")
        && Path::new(path).components().all(|part| matches!(part, Component::Normal(name) if name != ".git"))
}

pub(super) fn digest_of(path: &Path) -> io::Result<String> {
    let mut file = kuvo_os::files::open_plain(path)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

/// A file's digest, or where a link leads.
fn as_is(path: &Path) -> Option<String> {
    match std::fs::read_link(path) {
        Ok(to) => Some(format!("{LINK} {}", to.display())),
        Err(_) => digest_of(path).ok(),
    }
}

#[cfg(unix)]
pub(super) fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
pub(super) fn executable(_: &Path) -> bool { false }

fn split_z(said: &str) -> impl Iterator<Item = &str> {
    said.split('\0').filter(|path| !path.is_empty())
}

/// The paths git listed (`-z`).
pub(super) fn named(said: Option<String>) -> Result<BTreeSet<String>, String> {
    said.map(|said| split_z(&said).map(str::to_owned).collect()).ok_or_else(|| "git couldn't say what's in the project".to_owned())
}

pub(super) async fn git_long(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = safe::run(folder, args, safe::Intent::Own, &[], GIT_FOR).await?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim_end_matches(['\r', '\n']).to_owned())
    } else {
        let said = String::from_utf8_lossy(&output.stderr);
        Err(said.trim().lines().last().unwrap_or("git failed").to_owned())
    }
}

/// The working files changed from the commit in `folder` (all its files where it isn't a
/// repository), each with its digest, and those that are programs. `.env`-style files that git
/// ignores aren't among them.
pub async fn working(folder: &Path, is_git: bool) -> Result<(BTreeMap<String, String>, BTreeSet<String>), String> {
    let (mut paths, mut changed) = (BTreeSet::new(), BTreeSet::new());
    if is_git {
        let head = git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await.filter(|head| !head.is_empty());
        let said = match head {
            Some(_) => git(folder, &["diff", "--name-only", "-z", "--no-renames", "HEAD"], &[]).await,
            None => git(folder, &["ls-files", "-z", "--cached"], &[]).await,
        };
        changed.extend(split_z(&said.ok_or("git couldn't say what changed")?).map(str::to_owned));
        paths.extend(changed.iter().cloned());
        let untracked = git(folder, &["ls-files", "-z", "--others", "--exclude-standard"], &[]).await.ok_or("git couldn't say what's new")?;
        // (A `.env`-style file goes only where the project says, git ignoring it or not.)
        paths.extend(split_z(&untracked).filter(|path| !path.split('/').any(skipped) && !source::env_like(path)).map(str::to_owned));
    } else {
        let folder = folder.to_owned();
        let found = tokio::task::spawn_blocking(move || walk(&folder)).await.map_err(|error| error.to_string())?;
        paths.extend(found.map_err(|error| error.to_string())?);
    }
    let folder = folder.to_owned();
    tokio::task::spawn_blocking(move || {
        let (mut files, mut exec) = (BTreeMap::new(), BTreeSet::new());
        for path in paths.into_iter().filter(|path| safe_path(path)) {
            let at = folder.join(&path);
            match std::fs::symlink_metadata(&at) {
                Ok(meta) if meta.is_file() => {
                    files.insert(path.clone(), digest_of(&at).map_err(|error| error.to_string())?);
                    if executable(&at) { exec.insert(path); }
                }
                Ok(meta) if meta.is_symlink() && changed.contains(&path) => { files.insert(path, LINK.to_owned()); }
                // (A committed file with a folder in its place, not a submodule.)
                Ok(meta) if meta.is_dir() && changed.contains(&path) && std::fs::symlink_metadata(at.join(".git")).is_err() => {
                    files.insert(path, DELETED.to_owned());
                }
                // (Another link, or a submodule: left out.)
                Ok(_) => {}
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => { files.insert(path, DELETED.to_owned()); }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok((files, exec))
    }).await.map_err(|error| error.to_string())?
}

/// [`working`] in a copy: a file whose folder was made a link isn't the one Kuvo put there,
/// whatever it says.
pub(super) async fn here(folder: &Path, is_git: bool) -> Result<(BTreeMap<String, String>, BTreeSet<String>), String> {
    let (mut files, exec) = working(folder, is_git).await?;
    for (path, digest) in &mut files {
        if behind_link(folder, path) { *digest = LINK.to_owned(); }
    }
    Ok((files, exec))
}

/// Whether `folder` changed here since `placed` was put there: its commit, or its working files
/// (not counting `.env`-style ones). Taken as changed where it can't be told.
pub async fn own_changes(folder: &Path, placed: &super::model::Placed) -> bool {
    let is_git = folder.join(".git").exists();
    let head = if is_git { git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await } else { None };
    head != placed.head || differing(folder, placed).await.is_none_or(|files| !files.is_empty())
}

/// The working files that aren't as `placed` has them. None where it can't be told.
pub(super) async fn differing(folder: &Path, placed: &super::model::Placed) -> Option<BTreeSet<String>> {
    let is_git = folder.join(".git").exists();
    let (files, _) = here(folder, is_git).await.ok()?;
    let mut differing: BTreeSet<String> = files.iter().filter(|(path, digest)| placed.files.get(*path) != Some(*digest)).map(|(path, _)| path.clone()).collect();
    // (A submodule's folder that's gone is nothing of this computer's own.)
    if differing.iter().any(|path| files[path] == DELETED) {
        let submodules = live::submodules(folder, "HEAD").await.ok()?;
        differing.retain(|path| files[path] != DELETED || placed.files.contains_key(path) || !submodules.contains(path));
    }
    for (path, digest) in placed.files.iter().filter(|(path, _)| !files.contains_key(*path)) {
        // (A `.env`-style file git tracks is one of its files like any other: an edit to it here is
        // this computer's own. One git doesn't track is never among the working files now, so it's
        // left out of what was placed too.)
        if source::env_like(path) && !(is_git && git(folder, &["cat-file", "-e", &format!("HEAD:{path}")], &[]).await.is_some()) { continue; }
        // (git may have been told not to look at it, or to ignore it.)
        if !behind_link(folder, path) && digest_of(&folder.join(path)).is_ok_and(|is| is == *digest) { continue; }
        differing.insert(path.clone());
    }
    Some(differing)
}

/// Every file in a folder that isn't a repository, but build and cache folders and `.env`-style
/// files.
fn walk(folder: &Path) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    let mut folders = vec![(folder.to_owned(), String::new())];
    while let Some((dir, prefix)) = folders.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = entry.file_type()?;
            let path = format!("{prefix}{name}");
            if kind.is_dir() && !skipped(&name) && name != ".git" {
                folders.push((entry.path(), format!("{path}/")));
            } else if kind.is_file() && !source::env_like(&name) {
                found.push(path);
            }
        }
    }
    Ok(found)
}

/// Packs `directory` (a listed project here) for `from` (a computer's key), who has `ask` of it
/// already.
pub async fn build(home: &Path, directory: &str, from: &str, ask: &Ask) -> Result<Built, String> {
    build_for(home, directory, from, ask, Sending::Copy).await
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Sending { Copy, BringBack }

/// The project may have grown on this computer. Only the receiver can say how
/// much room it has for the return; packing local files needs just the archive.
pub(super) async fn build_return(home: &Path, directory: &str, from: &str, ask: &Ask) -> Result<Built, String> {
    build_for(home, directory, from, ask, Sending::BringBack).await
}

async fn build_for(home: &Path, directory: &str, from: &str, ask: &Ask, sending: Sending) -> Result<Built, String> {
    let (folder, entry) = source::listed(home, directory).ok_or("There's no such project here.")?;
    let copy_env = entry.get("copyEnv").and_then(serde_json::Value::as_bool) == Some(true);
    let facts = source::facts(home, directory).await.ok_or("There's no such project here.")?;
    let mut files = BTreeMap::new();
    if !ask.env_only {
        let (working, exec) = working(&folder, facts.git).await?;
        // (Not a file whose name isn't text either: it can't be named here, so it only looks gone.)
        for (path, digest) in working.into_iter().filter(|(path, digest)| digest != LINK && !(digest == DELETED && path.contains(char::REPLACEMENT_CHARACTER))) {
            let sent = digest != DELETED && ask.files.get(&path) != Some(&digest);
            let entry = Entry { sent, exec: exec.contains(&path), env: false, digest };
            files.insert(path, entry);
        }
        // (What the other computer has that's no longer changed here is left out: it puts that
        // back as its commit has it.)
    }
    if copy_env {
        for path in facts.env.into_iter().filter(|path| safe_path(path)) {
            let at = folder.join(&path);
            if std::fs::symlink_metadata(&at).is_ok_and(|info| kuvo_os::files::plain_file(&at, &info))
                && let Ok(digest) = digest_of(&at)
            {
                files.insert(path, Entry { digest, sent: true, exec: false, env: true });
            }
        }
    }
    std::fs::create_dir_all(packs(home)).map_err(|error| error.to_string())?;
    forget_old(home);
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|error| error.to_string())?;
    let making = packs(home).join(format!("making-{}", hex::encode(random)));
    let bundle = making.with_extension("bundle");
    let mut bundled = false;
    if !ask.env_only && facts.git && let Some(head) = &facts.head && ask.have.as_ref() != Some(head) {
        let known = match &ask.have {
            Some(have) => git(&folder, &["cat-file", "-e", &format!("{have}^{{commit}}")], &[]).await.is_some().then_some(have.as_str()),
            None => None,
        };
        let into = bundle.to_string_lossy().into_owned();
        let mut args = vec!["bundle", "create", "--quiet", &into, "HEAD", "--branches", "--tags"];
        if let Some(known) = known { args.extend(["--not", known]); }
        match git_long(&folder, &args).await {
            Ok(_) => bundled = true,
            // (Nothing new since what it has, on any branch.)
            Err(why) if why.contains("empty bundle") => {}
            Err(why) => return Err(why),
        }
    }
    let manifest = Manifest {
        format_version: 1,
        git: facts.git,
        head: facts.head.clone(),
        branch: facts.branch.clone(),
        remote: facts.remote.clone(),
        bundle: bundled,
        trip: None,
        original:None,
        deletions: true,
        files,
    };
    let (making_, bundle_, folder_) = (making.clone(), bundle.clone(), folder.clone());
    let written = tokio::task::spawn_blocking(move || write_pack(&making_, &manifest, bundled.then_some(bundle_.as_path()), &folder_, sending))
        .await.map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(&bundle);
    let (id, size) = match written {
        Ok(made) => made,
        Err(error) => { let _ = std::fs::remove_file(&making); return Err(error.to_string()); }
    };
    if sending == Sending::Copy && let Err(error) = Budget::Copy.check(size) {
        let _ = std::fs::remove_file(&making);
        return Err(error.to_string());
    }
    std::fs::rename(&making, pack_path(home, &id)).map_err(|error| error.to_string())?;
    std::fs::write(owner_path(home, &id), from).map_err(|error| error.to_string())?;
    Ok(Built { id, size })
}

/// Writes the pack, the same bytes for the same contents: its SHA-256 and size.
pub(super) fn write_pack(into: &Path, manifest: &Manifest, bundle: Option<&Path>, folder: &Path, sending: Sending) -> io::Result<(String, u64)> {
    struct Hashing<W> { inner: W, hash: Sha256, size: u64 }
    impl<W: Write> Write for Hashing<W> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let wrote = self.inner.write(bytes)?;
            self.hash.update(&bytes[..wrote]);
            self.size += wrote as u64;
            Ok(wrote)
        }
        fn flush(&mut self) -> io::Result<()> { self.inner.flush() }
    }
    let out = Hashing { inner: io::BufWriter::new(File::create(into)?), hash: Sha256::new(), size: 0 };
    let gz = flate2::GzBuilder::new().mtime(0).write(out, flate2::Compression::new(6));
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    let header = |size: u64, mode: u32| {
        let mut header = tar::Header::new_gnu();
        header.set_size(size);
        header.set_mode(mode);
        header.set_mtime(0);
        header.set_entry_type(tar::EntryType::Regular);
        header
    };
    let mut contents = Contents::default();
    if sending == Sending::Copy && manifest.files.len() > MAX_ENTRIES { return Err(too_many()); }
    let said = serde_json::to_vec(manifest)?;
    if sending == Sending::Copy { contents.add(said.len() as u64, true)?; }
    tar.append_data(&mut header(said.len() as u64, 0o644), "manifest.json", said.as_slice())?;
    if let Some(bundle) = bundle {
        let file = File::open(bundle)?;
        let size = file.metadata()?.len();
        if sending == Sending::Copy { contents.add(size, false)?; }
        tar.append_data(&mut header(size, 0o644), "bundle", file)?;
    }
    for (path, entry) in manifest.files.iter().filter(|(_, entry)| entry.sent) {
        // Reopen without following a link if it changed since we gathered the files.
        let file = kuvo_os::files::open_plain(&folder.join(path))?;
        let size = file.metadata()?.len();
        if sending == Sending::Copy { contents.add(size, false)?; }
        if path.len() as u64 + 7 > MAX_NAME { return Err(path_too_long()); }
        let mode = if entry.exec { 0o755 } else { 0o644 };
        // (Read only as far as it was when its size was taken: a file that grows meanwhile can't
        // make the entry lie about its size.)
        tar.append_data(&mut header(size, mode), format!("files/{path}"), file.take(size))?;
    }
    let mut out = tar.into_inner()?.finish()?;
    out.flush()?;
    out.inner.get_ref().sync_all()?;
    Ok((hex::encode(out.hash.finalize()), out.size))
}

/// Packs made more than a day ago, gone.
pub(super) fn forget_old(home: &Path) {
    let Ok(entries) = std::fs::read_dir(packs(home)) else { return };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|meta| meta.modified()).is_ok_and(|at| now.duration_since(at).unwrap_or_default() > KEPT_FOR);
        if old { let _ = std::fs::remove_file(entry.path()); }
    }
}

// A trip grants one peer access to this digest. Another trip or a
// legacy placement can independently use the same content.
pub(super) fn recipient(home:&Path, id:&str, peer:&str) -> PathBuf {
    packs(home).join(format!("{id}.{}.for", hex::encode(sha2::Sha256::digest(peer.as_bytes()))))
}

/// `len` bytes of pack `id` from `offset`, for `from` (only the computer it was made for).
pub fn chunk(home: &Path, from: &str, id: &str, offset: u64, len: u32) -> io::Result<Vec<u8>> {
    let gone = || io::Error::new(io::ErrorKind::NotFound, "There's no such pack here.");
    if !valid_id(id) { return Err(gone()); }
    if !recipient(home,id,from).is_file() {
        let owner = std::fs::read_to_string(owner_path(home, id)).map_err(|_| gone())?;
        if owner.trim() != from { return Err(gone()); }
    }
    part_of(&pack_path(home, id), offset, len).map_err(|error| if error.kind() == io::ErrorKind::NotFound { gone() } else { error })
}

pub(super) fn part_of(file: &Path, offset: u64, len: u32) -> io::Result<Vec<u8>> {
    if len > kuvo_peers::project_link::CHUNK { return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid chunk length.")); }
    let mut file = File::open(file)?;
    io::Seek::seek(&mut file, io::SeekFrom::Start(offset))?;
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(u64::from(len)).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether the pack at `pack` is the one named `id`.
pub fn verified(pack: &Path, id: &str) -> io::Result<bool> {
    Ok(digest_of(pack)? == id)
}

/// What unpacking a pack into a project here did.
pub struct Applied {
    pub placed: super::model::Placed,
    pub env_copied: bool,
}

fn cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::SeqCst)
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "The placement was cancelled.")
}

fn clean_unpacked(into: &Path) {
    let _ = std::fs::remove_dir_all(into);
    if let Some(parent) = into.parent()
        && parent.file_name().is_some_and(|name| name.to_string_lossy().starts_with(".kuvo-placing-"))
    {
        let _ = std::fs::remove_dir(parent);
    }
}

pub(super) fn unpack(pack: &Path, into: &Path, cancel: Arc<AtomicBool>) -> io::Result<Manifest> {
    let result = unpacking(pack, into, &cancel, Budget::Copy).and_then(|()| {
        let manifest: Manifest = serde_json::from_reader(io::BufReader::new(File::open(into.join("manifest.json"))?))?;
        if manifest.files.len() > MAX_ENTRIES { return Err(too_many()); }
        if manifest.format_version != 1 || !manifest.files.keys().all(|path| safe_path(path)) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "The project archive is damaged or came from a newer version of Kuvo."));
        }
        Ok(manifest)
    });
    if result.is_err() || cancelled(&cancel) {
        clean_unpacked(into);
    }
    result
}

pub(super) fn unpacking(pack: &Path, into: &Path, cancel: &AtomicBool, budget: Budget) -> io::Result<()> {
    if cancelled(cancel) { return Err(stopped()); }
    let _ = std::fs::remove_dir_all(into);
    #[cfg(test)]
    {
        let hold = UNPACK_HOLD.lock().unwrap().remove(pack);
        if let Some((reached, release)) = hold {
            let _ = reached.send(());
            let _ = release.blocking_recv();
        }
    }
    std::fs::create_dir_all(into)?;
    let gz = flate2::read::GzDecoder::new(io::BufReader::new(File::open(pack)?));
    // Include tar metadata and padding in a separate ceiling on the decompressed stream.
    let mut tar = tar::Archive::new(gz.take(budget.stream()));
    let mut contents = Contents { budget, ..Default::default() };
    tar.set_preserve_permissions(false);
    // The writer uses GNU long names. Read those explicitly so tar never collects
    // unbounded extension records in memory before handing us a file.
    let mut long_name = None;
    for entry in tar.entries()?.raw(true) {
        if cancelled(cancel) { return Err(stopped()); }
        let mut entry = entry?;
        if entry.header().entry_type().is_gnu_longname() {
            if long_name.is_some() || entry.size() > MAX_NAME { return Err(path_too_long()); }
            let mut name = String::new();
            entry.read_to_string(&mut name)?;
            if name.ends_with('\0') { name.pop(); }
            long_name = Some(name);
            continue;
        }
        let path = match long_name.take() {
            Some(name) => name,
            None => entry.path()?.to_string_lossy().into_owned(),
        };
        contents.add(entry.size(), path == "manifest.json")?;
        let fine = path == "manifest.json" || path == "bundle" || path.strip_prefix("files/").is_some_and(safe_path);
        if !fine || entry.header().entry_type() != tar::EntryType::Regular {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("A pack can't hold {path}.")));
        }
        let at = into.join(&path);
        if cancelled(cancel) { return Err(stopped()); }
        if let Some(parent) = at.parent() { std::fs::create_dir_all(parent)?; }
        if cancelled(cancel) { return Err(stopped()); }
        let size = entry.size();
        if io::copy(&mut entry, &mut File::create(&at)?)? != size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    if cancelled(cancel) { return Err(stopped()); }
    if tar.into_inner().limit() == 0 {
        return Err(match budget { Budget::Copy => too_big(), Budget::Return(_) => no_room() });
    }
    Ok(())
}

/// Return the digest actually installed, or None for local work. A copy
/// from an older release has no baseline until the two versions agree.
/// Keep local deletions too. Never follow links or truncate a shared inode.
fn put_env(folder: &Path, path: &str, from: &Path, previous: Option<&String>) -> io::Result<Option<String>> {
    use kuvo_os::files::{self, PinnedDirectory};
    let incoming = digest_of(from)?;
    let mut parent = folder.to_owned();
    let mut dir = PinnedDirectory::open(folder)?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        parent.push(part);
        if parts.peek().is_some() {
            dir = match dir.open_dir(part) {
                Ok(child) => child,
                Err(e) if e.kind() == io::ErrorKind::NotFound && previous.is_none() => {
                    std::fs::create_dir(&parent)?;
                    dir.open_dir(part)?
                }
                Err(_) => return Ok(None),
            };
            continue;
        }

        let mut current = match dir.open_file(part) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound && previous.is_none() => {
                files::set_permission_bits(from, 0o600)?;
                dir.check()?;
                return match files::publish_new_alone(from, &parent) {
                    Ok(()) => Ok(Some(incoming)),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(None),
                    Err(e) => Err(e),
                };
            }
            Err(_) => return Ok(None),
        };
        let stamp = files::opened_file_stamp(&current)?;
        let mut hash = Sha256::new();
        io::copy(&mut current, &mut hash)?;
        let local = hex::encode(hash.finalize());
        if local == incoming { return Ok(Some(incoming)); }
        if previous != Some(&local) { return Ok(None); }
        files::set_permission_bits(from, files::permission_bits(&current.metadata()?))?;
        drop(current);
        // Check the original name and revision again after syncing the new file.
        if dir.open_file(part).and_then(|file| files::opened_file_stamp(&file)).ok() != Some(stamp) {
            return Ok(None);
        }
        kuvo_store::files::replace_synced(from, &parent)?;
        return Ok(Some(incoming));
    }
    Err(io::ErrorKind::InvalidInput.into())
}

#[cfg(test)]
type ApplyHold = (tokio::sync::mpsc::UnboundedSender<()>, tokio::sync::oneshot::Receiver<()>);

/// (By folder: tests running side by side each hold their own.)
#[cfg(test)]
pub(super) type Holds = std::sync::Mutex<BTreeMap<PathBuf, ApplyHold>>;
#[cfg(test)]
pub(super) static APPLY_HOLD: Holds = std::sync::Mutex::new(BTreeMap::new());
#[cfg(test)]
pub(super) static UNPACK_HOLD: Holds = std::sync::Mutex::new(BTreeMap::new());
#[cfg(test)]
pub(super) static ASIDE_HOLD: Holds = std::sync::Mutex::new(BTreeMap::new());
#[cfg(test)]
static FETCHED_HOLD: Holds = std::sync::Mutex::new(BTreeMap::new());

/// Test-only: pauses the next `apply` for `folder` right after commits are checked out.
#[cfg(test)]
pub(super) fn hold_apply_at(folder: &Path) -> (tokio::sync::mpsc::UnboundedReceiver<()>, tokio::sync::oneshot::Sender<()>) {
    hold_at(&APPLY_HOLD, folder)
}

#[cfg(test)]
pub(super) fn hold_at(holds: &Holds, folder: &Path) -> (tokio::sync::mpsc::UnboundedReceiver<()>, tokio::sync::oneshot::Sender<()>) {
    let (reached, reached_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release, release_rx) = tokio::sync::oneshot::channel();
    if let Ok(mut slot) = holds.lock() {
        slot.insert(folder.to_owned(), (reached, release_rx));
    }
    (reached_rx, release)
}

#[cfg(test)]
pub(super) async fn held(holds: &Holds, folder: &Path) {
    let hold = holds.lock().ok().and_then(|mut slot| slot.remove(folder));
    if let Some((reached, release)) = hold {
        let _ = reached.send(());
        let _ = release.await;
    }
}

/// Unpacks `pack` into `folder` (made here, or placed before as `placed`): its commits, then its
/// working files. `staging` is this placement's own folder to unpack in. None where `folder`
/// changed here since it was placed (while the pack came, say): it's left as it is. So it is
/// where a commit would replace a file of the person's ([`NotApplied::InTheWay`]).
/// `cancel` stops it before the project itself is written; from then on `writing` is set and it
/// goes on to the end.
pub async fn apply(pack: &Path, staging: &Path, folder: &Path, placed: Option<&super::model::Placed>, placement: Option<&super::model::Placement>, cancel: Arc<AtomicBool>, writing: Option<Arc<AtomicBool>>) -> Result<Option<Applied>, NotApplied> {
    let staged_target = folder.starts_with(staging);
    if cancelled(&cancel) { return Err("The placement was cancelled.".into()); }
    // The placement keeps staging reserved until both blocking jobs finish.
    std::fs::create_dir_all(staging).map_err(|error| error.to_string())?;
    let scratch = tempfile::Builder::new().prefix("unpacked-").tempdir_in(staging)
        .map_err(|error| error.to_string())?;
    let unpacked = scratch.path().to_owned();
    let result = apply_in(pack, staging, unpacked, folder, staged_target, placed, placement, cancel, writing).await;
    // The scratch directory can contain the whole project, even on failure.
    let _ = tokio::task::spawn_blocking(move || drop(scratch)).await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn apply_in(pack: &Path, staging: &Path, unpacked: PathBuf, folder: &Path, staged_target: bool, placed: Option<&super::model::Placed>, placement: Option<&super::model::Placement>, cancel: Arc<AtomicBool>, writing: Option<Arc<AtomicBool>>) -> Result<Option<Applied>, NotApplied> {
    let (pack_, unpacked_, unpack_cancel) = (pack.to_owned(), unpacked.clone(), cancel.clone());
    let mut manifest = tokio::task::spawn_blocking(move || unpack(&pack_, &unpacked_, unpack_cancel)).await
        .map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
    if cancelled(&cancel) {
        return Err("The placement was cancelled.".into());
    }
    // Older computers ignore envOnly. Even if the source changed since
    // we checked it, this download must never touch Git or working files.
    let configuration = placed.filter(|_| placement.is_some_and(|p| p.env_only));
    if let Some(base) = configuration {
        manifest.files.retain(|path, entry| entry.env && entry.sent && source::env_like(path) && entry.digest != DELETED);
        manifest.git = false;
        manifest.head.clone_from(&base.head);
    }
    let previous = placed.filter(|_| configuration.is_none()).map(|placed| &placed.files);
    let first = previous.is_none() && !folder.join(".git").exists();
    let bundle = unpacked.join("bundle").to_string_lossy().into_owned();
    // The new commits come in first: that only adds to what git keeps, changes no file, and can
    // take a while, so it's done before the project is looked at again, not between that and
    // the write. (Only where the project has its own `.git`, so git never walks up into a
    // repository around it. A Stop during the fetch can leave a temporary pack inside `.git`
    // until git's own cleanup takes it.)
    if manifest.git && !first && manifest.bundle && folder.join(".git").exists() {
        git_long(
            folder,
            &["fetch", "--quiet", "--no-tags", "--no-recurse-submodules", "--no-write-fetch-head", &bundle, "HEAD"],
        )
        .await?;
    }
    #[cfg(test)]
    held(&FETCHED_HOLD, folder).await;
    if cancelled(&cancel) {
        return Err("The placement was cancelled.".into());
    }
    let before = previous.cloned().unwrap_or_default();
    // COMPAT(2027-03-24): A source from before `deletions`. Goes when every supported peer says it.
    if !manifest.deletions {
        manifest.files.retain(|path, entry| entry.digest != DELETED || before.get(path).is_none_or(|digest| digest == DELETED));
    }
    // (Not sent for being here already: it has to be.)
    if let Some((path, _)) = manifest.files.iter().find(|(path, entry)| !entry.sent && entry.digest != DELETED && before.get(*path) != Some(&entry.digest)) {
        return Err(format!("{path} isn't here as it was: copy it again.").into());
    }
    // (Looked at again just before anything here is written: a session's edits since stay.)
    if let Some(placed) = placed && own_changes(folder, placed).await {
        return Ok(None);
    }
    if cancelled(&cancel) { return Err(stopped().to_string().into()); }
    if !staged_target && let Some(writing) = &writing {
        writing.store(true, Ordering::SeqCst);
        if cancelled(&cancel) {
            return Err("The placement was cancelled.".into());
        }
    }
    // What the update changes that's here now, and whether it can.
    let changes = manifest.files.iter()
        .filter(|(path, entry)| before.get(*path).or_else(|| placed?.env_files.get(*path)) != Some(&entry.digest))
        .map(|(path, _)| path)
        .chain(before.keys().filter(|path| !manifest.files.contains_key(*path)))
        .filter(|path| safe_path(path)).cloned();
    let open = open_files(folder, manifest.head.as_deref().filter(|_| manifest.git && !first), changes).await;
    if !open.is_empty() { return Err(NotApplied::Open(open)); }
    if let Some(head) = manifest.head.as_deref().filter(|_| manifest.git && !first) {
        let full = live::submodules_in_the_way(folder, head).await?;
        if !full.is_empty() { return Err(NotApplied::InTheWay(full)); }
    }
    let aside = Aside { folder: folder.to_owned(), into: live::aside_in(staging) };
    if let Some(from) = placed.filter(|_| !staged_target && configuration.is_none()) {
        let files = manifest.files.iter().filter(|(_, entry)| !entry.env).map(|(path, entry)| (path.clone(), entry.digest.clone())).collect();
        live::begin(staging, folder, from, manifest.head.as_deref(), files).await?;
    }
    // (Whatever ends it early, whoever asked mends it: [`live::recover`].)
    let wrote = write_in(&manifest, staging, &unpacked, folder, first, staged_target, placed, &before, aside, placement, &cancel).await?;
    let Some(Wrote { gone, env_files, env_copied, kept, branches }) = wrote else { return Ok(None) };
    Ok(Some(Applied {
        placed: super::model::Placed {
            head: manifest.head,
            // (What was put back as its commit has it isn't a difference. What's gone is, while
            // the commit still has it.)
            files: match configuration {
                Some(base) => base.files.clone(),
                None => manifest.files.into_iter()
                    .filter(|(path, entry)| !entry.env && !kept.contains(path) && (entry.digest != DELETED || gone.contains(path)))
                    .map(|(path, entry)| (path, entry.digest)).collect(),
            },
            env_files,
            kept,
            branches,
        },
        env_copied,
    }))
}

/// What [`write_in`] did.
struct Wrote {
    /// Files the commit has that are deleted here as they are on the source.
    gone: BTreeSet<String>,
    env_files: BTreeMap<String, String>,
    env_copied: bool,
    /// Files here that are the person's, where the source has its own.
    kept: Vec<String>,
    branches: BTreeMap<String, String>,
}

/// Writes the project itself, as `manifest` has it. What Kuvo put here before (`before`) moves
/// aside where it changes, git takes the project to the commit, and the source's own files go in
/// where there's nothing. None: a file changed here meanwhile.
#[allow(clippy::too_many_arguments)]
async fn write_in(manifest: &Manifest, staging: &Path, unpacked: &Path, folder: &Path, first: bool, staged_target: bool, placed: Option<&super::model::Placed>, before: &BTreeMap<String, String>, aside: Aside, placement: Option<&super::model::Placement>, cancel: &Arc<AtomicBool>) -> Result<Option<Wrote>, NotApplied> {
    let said = |error: io::Error| NotApplied::Failed(error.to_string());
    if manifest.git && !first { live::unstage(folder, staging).await?; }
    for (path, digest) in before.iter().filter(|(path, digest)| *digest != DELETED && safe_path(path)) {
        if manifest.files.get(path).is_some_and(|entry| entry.digest == *digest) { continue; }
        if !aside.take(path, digest).map_err(said)? { return Ok(None); }
    }
    #[cfg(test)]
    held(&ASIDE_HOLD, folder).await;
    let mut branches = placed.map(|p| p.branches.clone()).unwrap_or_default();
    if manifest.git {
        let head = manifest.head.as_deref().ok_or("The copy has no commit.")?;
        if first {
            if !manifest.bundle { return Err("The copy has no commits.".into()); }
            let parent = folder.parent().ok_or("No folder for it.")?;
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            let (bundle, into) = (unpacked.join("bundle").to_string_lossy().into_owned(), folder.to_string_lossy().into_owned());
            git_long(parent, &["clone", "--quiet", "--no-checkout", &bundle, &into]).await?;
            match manifest.remote.as_deref().or_else(|| placement.and_then(|p| p.remote.as_deref())) {
                Some(remote) => git_long(folder, &["remote", "set-url", "origin", remote]).await?,
                None => git_long(folder, &["remote", "remove", "origin"]).await?,
            };
        }
        let now = git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        if first || now.as_deref() != Some(head) {
            // (Looked at again: a commit made here since stays.)
            if let Some(placed) = placed && placed.head != now { return Ok(None); }
            let on = if first { None } else { live::on_branch(folder).await };
            // (A copy that was here already leaves its branch for the commit, and the branch moves
            // there after: `-B` would move it from wherever it is by then.)
            let mut args = vec!["checkout", "--quiet", "--no-overwrite-ignore"];
            match manifest.branch.as_deref().filter(|_| first) {
                Some(branch) => args.extend(["-B", branch, head]),
                None => args.extend(["--detach", head]),
            }
            while let Err(refused) = git_writing(folder, &args).await {
                let NotApplied::InTheWay(paths) = refused else { return Err(refused) };
                let (persons, kuvos) = live::sorted_out(folder, staging, head, placed, &paths).await?;
                if !persons.is_empty() { return Err(NotApplied::InTheWay(persons)); }
                for (path, digest) in &kuvos {
                    if !aside.take(path, digest).map_err(said)? { return Err(NotApplied::InTheWay(vec![path.clone()])); }
                }
            }
            if !first && let Some(now) = now {
                if live::committed_since(folder, on.as_deref(), &now, head).await? { return Ok(None); }
                if let Some(on) = on { branches.insert(on, now); }
            }
        }
        if !first && let Some(branch) = &manifest.branch && live::on_branch(folder).await.is_none() {
            if !live::follow(folder, branch, head, &branches).await { return Ok(None); }
        }
    } else {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    #[cfg(test)]
    held(&APPLY_HOLD, folder).await;
    if staged_target && cancelled(cancel) { return Err(stopped().to_string().into()); }
    // (The index is as the commit is: nothing's staged.) Each file of the commit's that makes way
    // is read before it's compared with the commit, so what's read is the commit's.
    let (mut tracked, mut same, mut committed, mut submodules) = (BTreeSet::new(), BTreeSet::new(), BTreeMap::new(), BTreeSet::new());
    if manifest.git {
        submodules = live::submodules(folder, "HEAD").await?;
        tracked = named(git(folder, &["ls-files", "-z", "--cached"], &[]).await)?;
        let going: Vec<String> = manifest.files.keys().filter(|path| tracked.contains(*path)).cloned().collect();
        let (at, paths) = (folder.to_owned(), going.clone());
        committed = tokio::task::spawn_blocking(move || paths.into_iter().filter_map(|path| {
            let is = as_is(&at.join(&path))?;
            Some((path, is))
        }).collect::<BTreeMap<_, _>>()).await.map_err(|error| error.to_string())?;
        same = as_committed(folder, staging, "HEAD", &going).await?;
    }
    // What's no longer changed there, as the commit has it. (Without `--force`, `checkout-index`
    // writes only where there's nothing.)
    for path in before.keys().filter(|path| !manifest.files.contains_key(*path) && tracked.contains(*path)) {
        if std::fs::symlink_metadata(folder.join(path)).is_err() && !behind_link(folder, path) {
            let _ = git_long(folder, &["checkout-index", "--quiet", "--index", "--", path]).await;
            // (It leaves out a file git was told not to look at.)
            if std::fs::symlink_metadata(folder.join(path)).is_err() {
                git_long(folder, &["--literal-pathspecs", "checkout", "--quiet", "--ignore-skip-worktree-bits", "--", path]).await?;
            }
        }
    }
    let (folder, unpacked, files, before) = (folder.to_owned(), unpacked.to_owned(), manifest.files.clone(), before.clone());
    let stage_cancel = staged_target.then(|| cancel.clone());
    let mut env_files = placed.map(|p| p.env_files.clone()).unwrap_or_default();
    let wrote = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let (mut env_copied, mut kept, mut gone) = (false, Vec::new(), BTreeSet::new());
        env_files.retain(|path, _| !tracked.contains(path));
        // (What's gone first: a folder's files may make way for a file of its name.)
        let (gone_there, there): (Vec<_>, Vec<_>) = files.iter().partition(|(_, entry)| entry.digest == DELETED);
        for (path, entry) in gone_there.into_iter().chain(there) {
            if stage_cancel.as_deref().is_some_and(cancelled) { return Err(stopped()); }
            let (from, to) = (unpacked.join("files").join(path), folder.join(path));
            if entry.env {
                if let Some(digest) = put_env(&folder, path, &from, env_files.get(path))? {
                    env_files.insert(path.clone(), digest);
                    env_copied = true;
                } else {
                    kept.push(path.clone());
                }
                continue;
            }
            // Here already, and it stayed.
            if entry.digest != DELETED && before.get(path) == Some(&entry.digest) && std::fs::symlink_metadata(aside.at(path, &entry.digest)).is_err() {
                #[cfg(unix)]
                if executable(&to) != entry.exec { kuvo_os::files::set_permission_bits(&to, if entry.exec { 0o755 } else { 0o644 })?; }
                continue;
            }
            // (A submodule's folder goes only where it's empty.)
            if submodules.contains(path) && std::fs::symlink_metadata(&to).is_ok_and(|meta| meta.is_dir()) && std::fs::remove_dir(&to).is_err() {
                kept.push(path.clone());
                continue;
            }
            // The commit's own file makes way, unless it was edited since.
            if tracked.contains(path) && let Ok(meta) = std::fs::symlink_metadata(&to) && !meta.is_dir() {
                let gone = same.contains(path) && match committed.get(path) {
                    Some(is) if meta.is_symlink() => as_is(&to).as_ref() == Some(is) && kuvo_os::files::remove_link(&to).map(|()| true)?,
                    Some(digest) => aside.take(path, digest)?,
                    None => false,
                };
                if !gone {
                    kept.push(path.clone());
                    continue;
                }
            }
            if entry.digest == DELETED {
                if tracked.contains(path) { gone.insert(path.clone()); }
                continue;
            }
            env_files.remove(path);
            let from = if entry.sent { from } else { aside.at(path, &entry.digest) };
            if !put_new(&folder, path, &from, entry.exec)? { kept.push(path.clone()); }
        }
        Ok(Wrote { gone, env_files, env_copied, kept, branches })
    }).await.map_err(|error| error.to_string())?.map_err(said)?;
    Ok(Some(wrote))
}

/// Test-only: the pack `made` for `ask`, as a computer from before `deletions` made it: a file it
/// was told of and hasn't changed any more is said to be gone, like one that was deleted.
#[cfg(test)]
pub(super) fn as_older(made: &Path, ask: &Ask) -> PathBuf {
    let into = made.with_extension("unpacked");
    let mut manifest = unpack(made, &into, Arc::default()).unwrap();
    manifest.deletions = false;
    for path in ask.files.keys() {
        manifest.files.entry(path.clone()).or_insert_with(|| Entry { digest: DELETED.into(), sent: false, exec: false, env: false });
    }
    let older = made.with_extension("older");
    write_pack(&older, &manifest, manifest.bundle.then(|| into.join("bundle")).as_deref(), &into.join("files"), Sending::Copy).unwrap();
    older
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pack_names_only_files_inside_its_project() {
        for fine in ["README.md", "src/main.rs", ".github/workflows/ci.yml", ".env"] { assert!(safe_path(fine), "{fine}"); }
        for not in ["", "../x", "/etc/passwd", "a/../../b", ".git/config", "src/.git/hooks/pre-commit", "./x"] { assert!(!safe_path(not), "{not}"); }
    }

    #[test]
    fn long_project_names_round_trip_within_the_budget() {
        let test = tempfile::tempdir().unwrap();
        let pack = test.path().join("pack.tgz");
        let into = test.path().join("unpacked");
        let name = "a".repeat(120);
        let file = test.path().join(&name);
        std::fs::write(&file, b"here").unwrap();
        let mut manifest = Manifest { format_version: 1, ..Default::default() };
        manifest.files.insert(name.clone(), Entry { digest: digest_of(&file).unwrap(), sent: true, exec: false, env: false });
        write_pack(&pack, &manifest, None, test.path(), Sending::Copy).unwrap();
        unpack(&pack, &into, Arc::new(AtomicBool::new(false))).unwrap();
        assert_eq!(std::fs::read(into.join("files").join(name)).unwrap(), b"here");
    }

    #[test]
    fn project_files_share_one_budget() {
        let mut contents = Contents::default();
        contents.add(512, true).unwrap();
        contents.add(MOST - 512, false).unwrap();
        let reason = contents.add(1, false).unwrap_err().to_string();
        assert!(reason.contains("4 GiB") && reason.contains("try again"), "{reason}");
        let mut full = Contents { entries: MAX_ENTRIES, ..Default::default() };
        assert!(full.add(0, false).is_err());
    }

    #[test]
    fn a_return_can_grow_past_all_copy_limits_but_is_bounded_by_local_space() {
        let room = MOST + MAX_MANIFEST + 2;
        let budget = Budget::Return(room);
        let mut contents = Contents { budget, entries: MAX_ENTRIES, ..Default::default() };
        contents.add(MAX_MANIFEST + 1, true).unwrap();
        contents.add(MOST + 1, false).unwrap();
        assert_eq!(contents.add(1, false).unwrap_err().kind(), io::ErrorKind::StorageFull);
        let built = Built { id: "a".repeat(64), size: room };
        assert!(built.check(Budget::Copy).is_err());
        let offer = serde_json::to_value(&built).unwrap();
        assert_eq!(Built::offered(&offer, budget).unwrap(), built);
        assert!(Built::offered(&offer, Budget::Copy).unwrap_err().to_string().contains("4 GiB"));
        assert!(Built::offered(&offer, Budget::Return(room - 1)).is_err());
    }

    #[test]
    fn a_copy_is_bounded_before_fetching() {
        let id = "a".repeat(64);
        for (size, allowed) in [(MOST, true), (MOST + 1, false)] {
            assert_eq!(serde_json::from_value::<Built>(serde_json::json!({"id":id,"size":size})).is_ok(), allowed);
        }
    }

    #[test]
    fn an_oversize_entry_is_refused_before_creating_the_file() {
        let test = tempfile::tempdir().unwrap();
        let pack = test.path().join("pack.tgz");
        let into = test.path().join("unpacked");
        for (name, size) in [("files/data", MOST + 1), ("manifest.json", 64 << 20)] {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_path(name).unwrap();
            header.set_size(size);
            header.set_cksum();
            let mut gzip = flate2::write::GzEncoder::new(File::create(&pack).unwrap(), flate2::Compression::fast());
            gzip.write_all(header.as_bytes()).unwrap();
            gzip.finish().unwrap();
            let error = unpack(&pack, &into, Arc::new(AtomicBool::new(false))).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(!into.exists());
        }
    }

    #[test]
    fn a_cancelled_unpack_stops_before_writing() {
        let test = tempfile::tempdir().unwrap();
        let into = test.path().join(".kuvo-placing-plc_cancelled/unpacked");
        let error = unpack(&test.path().join("missing.tgz"), &into, Arc::new(AtomicBool::new(true))).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert!(!test.path().join(".kuvo-placing-plc_cancelled").exists());
    }

    /// A `.env` file git doesn't ignore (new, never committed) goes with a copy only where the
    /// project says its `.env`-style files may, like one git ignores.
    #[tokio::test]
    async fn an_env_file_git_doesnt_ignore_goes_only_where_the_project_says() {
        let test = tempfile::tempdir().unwrap();
        let (folder, home) = (test.path().join("app"), test.path().join("home"));
        std::fs::create_dir_all(&folder).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&folder).status().unwrap().success());
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "T"]);
        std::fs::write(folder.join("README.md"), "app\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "first"]);
        std::fs::write(folder.join(".env"), "TOKEN=secret\n").unwrap();
        std::fs::write(folder.join("notes.txt"), "new\n").unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = serde_json::json!({"version": 1, "projects": [{"directory": folder.to_string_lossy(), "name": "app"}]});
        std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let built = build(&home, folder.to_str().unwrap(), "mac", &Ask::default()).await.unwrap();
        let manifest = unpack(&pack_path(&home, &built.id), &test.path().join("unpacked"), Arc::new(AtomicBool::new(false))).unwrap();
        assert!(manifest.files.contains_key("notes.txt"));
        assert!(!manifest.files.contains_key(".env"), "{:?}", manifest.files.keys().collect::<Vec<_>>());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sharing_env_files_never_reads_a_link_outside_the_project() {
        let test = tempfile::tempdir().unwrap();
        let home = test.path();
        let folder = home.join("project");
        std::fs::create_dir_all(&folder).unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&folder).status().unwrap().success());
        std::fs::write(home.join("outside"), "private").unwrap();
        std::os::unix::fs::symlink("../outside", folder.join(".env")).unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = serde_json::json!({"version":1,"projects":[{"directory":folder, "name":"app","copyEnv":true}]});
        std::fs::write(home.join("box/projects.json"), projects.to_string()).unwrap();
        let built = build(home, folder.to_str().unwrap(), "x", &Ask::default()).await.unwrap();
        let manifest = unpack(&pack_path(home, &built.id), &home.join("unpacked"), Arc::default()).unwrap();
        assert!(!manifest.files.contains_key(".env"));
    }

    #[tokio::test]
    async fn configuration_from_an_older_computer_cannot_replace_project_files() {
        let test = tempfile::tempdir().unwrap();
        let home = test.path();
        let source = home.join("source");
        let folder = home.join("copy");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = serde_json::json!({"version":1,"projects":[{"directory":source, "name":"app","copyEnv":true}]});
        std::fs::write(home.join("box/projects.json"), projects.to_string()).unwrap();
        std::fs::write(source.join(".env"), "shared").unwrap();
        std::fs::write(source.join("README"), "changed during clone").unwrap();
        std::fs::write(folder.join("README"), "original").unwrap();
        let (files, _) = working(&folder, false).await.unwrap();
        let base = super::super::model::Placed { files, ..Default::default() };
        let request = serde_json::from_value(serde_json::json!({
            "id":"p", "from":"mac", "source":source, "name":"app", "state":"copying", "envOnly":true
        })).unwrap();
        // Simulate a source that ignored the extra field and sent all its files.
        let built = build(home, source.to_str().unwrap(), "x", &Ask::default()).await.unwrap();
        let applied = apply(&pack_path(home, &built.id), &home.join("staging"), &folder,
            Some(&base), Some(&request), Arc::default(), None).await.unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("README")).unwrap(), "original");
        assert_eq!(applied.placed.files, base.files);
        assert_eq!(std::fs::read_to_string(folder.join(".env")).unwrap(), "shared");
        assert_eq!(applied.placed.env_files[".env"], digest_of(&folder.join(".env")).unwrap());
    }

    #[tokio::test]
    async fn a_refresh_keeps_the_local_env_and_copies_new_files() {
        let test = tempfile::tempdir().unwrap();
        let home = test.path();
        let source = home.join("source");
        let folder = home.join("copy");
        let staging = home.join("staging");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = serde_json::json!({"version":1,"projects":[{"directory":source, "name":"app","copyEnv":true}]});
        std::fs::write(home.join("box/projects.json"), projects.to_string()).unwrap();
        std::fs::write(source.join(".env"), "source").unwrap();
        let ask = Ask::default();
        let build_copy = || build(home, source.to_str().unwrap(), "x", &ask);
        let first = build_copy().await.unwrap();
        let applied = apply(&pack_path(home, &first.id), &staging, &folder, None, None, Arc::default(), None).await.unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(folder.join(".env")).unwrap(), "source");
        let placed = applied.placed;
        std::fs::write(source.join(".env"), "second").unwrap();
        let next = build_copy().await.unwrap();
        let applied = apply(&pack_path(home, &next.id), &staging, &folder, Some(&placed), None, Arc::default(), None).await.unwrap().unwrap();
        live::settle(&staging, &home.join("kept")).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join(".env")).unwrap(), "second");
        // Reload just as a restarted computer would.
        let placed: super::super::model::Placed = serde_json::from_value(serde_json::to_value(applied.placed).unwrap()).unwrap();
        std::fs::write(folder.join(".env"), "local").unwrap();
        std::fs::write(source.join("README"), "new").unwrap();
        let refresh = build_copy().await.unwrap();
        let result = apply(&pack_path(home, &refresh.id), &staging, &folder, Some(&placed), None, Arc::default(), None).await.unwrap().unwrap();
        live::settle(&staging, &home.join("kept")).unwrap();
        assert_eq!(result.placed.kept, [".env"]);
        assert_eq!(result.placed.env_files, placed.env_files);
        assert!(!result.placed.files.contains_key(".env"));
        assert_eq!(std::fs::read_to_string(folder.join(".env")).unwrap(), "local");
        assert_eq!(std::fs::read_to_string(folder.join("README")).unwrap(), "new");

        // An older copy has no saved hash. It must not adopt the other
        // computer's digest while the files differ.
        let mut legacy = result.placed;
        legacy.env_files.clear();
        let kept = apply(&pack_path(home, &refresh.id), &staging, &folder, Some(&legacy), None, Arc::default(), None).await.unwrap().unwrap();
        assert_eq!(kept.placed.kept, [".env"]);
        assert!(kept.placed.env_files.is_empty());
        assert_eq!(std::fs::read_to_string(folder.join(".env")).unwrap(), "local");
    }

    /// A refresh pulled while a session here edits the project: the edit made meanwhile stays,
    /// and the refresh is left for later; with nothing changed here it goes.
    #[tokio::test]
    async fn an_edit_made_here_while_a_refresh_came_is_kept() {
        let test = tempfile::tempdir().unwrap();
        let (mac, there, home) = (test.path().join("mac"), test.path().join("there"), test.path().join("home"));
        std::fs::create_dir_all(&mac).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&mac).status().unwrap().success());
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "T"]);
        std::fs::write(mac.join("README.md"), "app\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "first"]);
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = serde_json::json!({"version": 1, "projects": [{"directory": mac.to_string_lossy(), "name": "app"}]});
        std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let source = mac.to_str().unwrap();

        let first = build(&home, source, "x", &Ask::default()).await.unwrap();
        let applied = apply(&pack_path(&home, &first.id), &test.path().join("staging"), &there, None, None, Arc::new(AtomicBool::new(false)), None).await.unwrap().unwrap();
        let placed = applied.placed;

        // The Mac edits; a refresh is packed, and meanwhile a session here edits the same file.
        std::fs::write(mac.join("README.md"), "the mac's edit\n").unwrap();
        let ask = Ask { have: placed.head.clone(), files: placed.files.clone(), ..Default::default() };
        let refresh = build(&home, source, "x", &ask).await.unwrap();
        std::fs::write(there.join("README.md"), "the session's edit\n").unwrap();
        let kept = apply(&pack_path(&home, &refresh.id), &test.path().join("staging"), &there, Some(&placed), None, Arc::new(AtomicBool::new(false)), None).await.unwrap();
        assert!(kept.is_none());
        assert_eq!(std::fs::read_to_string(there.join("README.md")).unwrap(), "the session's edit\n");

        // Nothing changed here: it goes.
        std::fs::write(there.join("README.md"), "app\n").unwrap();
        let went = apply(&pack_path(&home, &refresh.id), &test.path().join("staging"), &there, Some(&placed), None, Arc::new(AtomicBool::new(false)), None).await.unwrap();
        assert!(went.is_some());
        assert_eq!(std::fs::read_to_string(there.join("README.md")).unwrap(), "the mac's edit\n");
    }

    /// A session here edits a committed file while a refresh's new commits are still coming in:
    /// the edit stays, and the refresh is left for later instead of checking the commit out over it.
    #[tokio::test]
    async fn an_edit_made_while_a_refresh_fetches_its_commits_is_kept() {
        let test = tempfile::tempdir().unwrap();
        let (mac, there, home) = (test.path().join("mac"), test.path().join("there"), test.path().join("home"));
        std::fs::create_dir_all(&mac).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&mac).status().unwrap().success());
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "T"]);
        std::fs::write(mac.join("README.md"), "app\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "first"]);
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = serde_json::json!({"version": 1, "projects": [{"directory": mac.to_string_lossy(), "name": "app"}]});
        std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let source = mac.to_str().unwrap();
        let first = build(&home, source, "x", &Ask::default()).await.unwrap();
        let applied = apply(&pack_path(&home, &first.id), &test.path().join("staging"), &there, None, None, Arc::new(AtomicBool::new(false)), None).await.unwrap().unwrap();
        let placed = applied.placed;

        // The Mac commits; its refresh comes, and while its commits are fetched a session edits.
        std::fs::write(mac.join("README.md"), "the mac's edit\n").unwrap();
        git(&["commit", "-qam", "second"]);
        let refresh = build(&home, source, "x", &Ask { have: placed.head.clone(), files: placed.files.clone(), ..Default::default() }).await.unwrap();
        let (mut reached, release) = hold_at(&FETCHED_HOLD, &there);
        let applying = {
            let (pack, staging, there, placed) = (pack_path(&home, &refresh.id), test.path().join("staging"), there.clone(), placed.clone());
            tokio::spawn(async move { apply(&pack, &staging, &there, Some(&placed), None, Arc::new(AtomicBool::new(false)), None).await })
        };
        tokio::time::timeout(std::time::Duration::from_secs(60), reached.recv()).await.expect("the refresh never fetched").unwrap();
        std::fs::write(there.join("README.md"), "the session's edit\n").unwrap();
        release.send(()).unwrap();
        let applied = applying.await.unwrap().unwrap();
        assert!(applied.is_none(), "the refresh went over an edit made here");
        assert_eq!(std::fs::read_to_string(there.join("README.md")).unwrap(), "the session's edit\n");
    }

    /// Every kind of `.env`-style file, ignored or not, at the top or in a folder, stays out of a
    /// copy unless the project says.
    #[tokio::test]
    async fn no_env_style_file_goes_unless_the_project_says() {
        let test = tempfile::tempdir().unwrap();
        let (folder, home) = (test.path().join("app"), test.path().join("home"));
        std::fs::create_dir_all(folder.join("web")).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&folder).status().unwrap().success());
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "T"]);
        std::fs::write(folder.join(".gitignore"), ".env.production\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "first"]);
        for path in [".env", ".env.local", ".env.production", "web/.env", "web/.env.development.local"] {
            std::fs::write(folder.join(path), "TOKEN=secret\n").unwrap();
        }
        std::fs::write(folder.join("web/notes.txt"), "new\n").unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = serde_json::json!({"version": 1, "projects": [{"directory": folder.to_string_lossy(), "name": "app"}]});
        std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let built = build(&home, folder.to_str().unwrap(), "mac", &Ask::default()).await.unwrap();
        let manifest = unpack(&pack_path(&home, &built.id), &test.path().join("unpacked"), Arc::new(AtomicBool::new(false))).unwrap();
        assert!(manifest.files.contains_key("web/notes.txt"));
        let env: Vec<&String> = manifest.files.keys().filter(|path| source::env_like(path)).collect();
        assert!(env.is_empty(), "{env:?}");
    }

    /// A `.env` the project commits is one of its files like any other: an edit to it here is
    /// this computer's own, and a refresh with a new commit from the Mac leaves it as it is.
    #[tokio::test]
    async fn an_edit_here_to_a_committed_env_file_is_kept_through_a_refresh() {
        let test = tempfile::tempdir().unwrap();
        let (mac, there, home) = (test.path().join("mac"), test.path().join("there"), test.path().join("home"));
        std::fs::create_dir_all(&mac).unwrap();
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&mac).status().unwrap().success());
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "T"]);
        std::fs::write(mac.join("README.md"), "app\n").unwrap();
        std::fs::write(mac.join(".env"), "MODE=dev\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "first"]);
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = serde_json::json!({"version": 1, "projects": [{"directory": mac.to_string_lossy(), "name": "app"}]});
        std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let source = mac.to_str().unwrap();
        let first = build(&home, source, "x", &Ask::default()).await.unwrap();
        let applied = apply(&pack_path(&home, &first.id), &test.path().join("staging"), &there, None, None, Arc::new(AtomicBool::new(false)), None).await.unwrap().unwrap();
        let placed = applied.placed;

        // A session here edits the committed .env; the Mac commits something else.
        std::fs::write(there.join(".env"), "MODE=sandbox\n").unwrap();
        assert!(own_changes(&there, &placed).await, "an edit to a committed file is this computer's own");
        std::fs::write(mac.join("README.md"), "the mac's edit\n").unwrap();
        git(&["commit", "-qam", "second"]);
        let ask = Ask { have: placed.head.clone(), files: placed.files.clone(), ..Default::default() };
        let refresh = build(&home, source, "x", &ask).await.unwrap();
        let _ = apply(&pack_path(&home, &refresh.id), &test.path().join("staging"), &there, Some(&placed), None, Arc::new(AtomicBool::new(false)), None).await;
        assert_eq!(std::fs::read_to_string(there.join(".env")).unwrap(), "MODE=sandbox\n");
    }
}
