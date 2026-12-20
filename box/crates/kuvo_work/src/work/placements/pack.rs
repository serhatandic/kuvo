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

use super::source;
use crate::work::projects::git;
use kuvo_services::git::safe;

/// Folders that are made again by building, or kept as caches: never copied, whatever git says.
const SKIPPED: [&str; 16] = [
    "node_modules", "target", "build", "dist", ".venv", "venv", "__pycache__", ".cache", ".next",
    ".nuxt", ".gradle", ".turbo", ".parcel-cache", ".pytest_cache", ".mypy_cache", "DerivedData",
];
/// What a working file is when it's gone (deleted from its commit).
pub const DELETED: &str = "deleted";
/// The largest pack made.
const MOST: u64 = 4 << 30;
/// How long a pack is kept for the computer that asked for it.
const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// git bundling or cloning a big repository.
const GIT_FOR: Duration = Duration::from_secs(15 * 60);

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
    pub files: BTreeMap<String, Entry>,
}

/// A pack made: its name (its SHA-256) and size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Built {
    pub id: String,
    pub size: u64,
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn packs(home: &Path) -> PathBuf { home.join("box/packs") }

pub fn pack_path(home: &Path, id: &str) -> PathBuf { packs(home).join(format!("{id}.tgz")) }

fn owner_path(home: &Path, id: &str) -> PathBuf { packs(home).join(format!("{id}.for")) }

/// A relative path git or a pack may name, never out of its folder or into `.git`.
pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with("./")
        && Path::new(path).components().all(|part| matches!(part, Component::Normal(name) if name != ".git"))
}

fn digest_of(path: &Path) -> io::Result<String> {
    let mut file = kuvo_os::files::open_plain(path)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable(_: &Path) -> bool { false }

fn split_z(said: &str) -> impl Iterator<Item = &str> {
    said.split('\0').filter(|path| !path.is_empty())
}

pub(super) async fn git_long(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = safe::run(folder, args, safe::Intent::Own, &[], GIT_FOR).await?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        let said = String::from_utf8_lossy(&output.stderr);
        Err(said.trim().lines().last().unwrap_or("git failed").to_owned())
    }
}

/// The working files changed from the commit in `folder` (all its files where it isn't a
/// repository), each with its digest, and those that are programs. `.env`-style files that git
/// ignores aren't among them.
pub async fn working(folder: &Path, is_git: bool) -> Result<(BTreeMap<String, String>, BTreeSet<String>), String> {
    let mut paths = BTreeSet::new();
    if is_git {
        let head = git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await.filter(|head| !head.is_empty());
        let changed = match head {
            Some(_) => git(folder, &["diff", "--name-only", "-z", "--no-renames", "HEAD"], &[]).await,
            None => git(folder, &["ls-files", "-z", "--cached"], &[]).await,
        };
        let changed = changed.ok_or("git couldn't say what changed")?;
        paths.extend(split_z(&changed).map(str::to_owned));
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
                // (A link or a folder git names: left out.)
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => { files.insert(path, DELETED.to_owned()); }
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok((files, exec))
    }).await.map_err(|error| error.to_string())?
}

/// Whether `folder` changed here since `placed` was put there: its commit, or its working files
/// (not counting `.env`-style ones). Taken as changed where it can't be told.
pub async fn own_changes(folder: &Path, placed: &super::model::Placed) -> bool {
    let is_git = folder.join(".git").exists();
    let head = if is_git { git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await } else { None };
    if head != placed.head { return true; }
    let Ok((files, _)) = working(folder, is_git).await else { return true };
    // (A `.env`-style file git tracks is one of its files like any other: an edit to it here is
    // this computer's own. One git doesn't track is never among the working files now, so it's
    // left out of what was placed too.)
    let mut then: BTreeMap<&String, &String> = BTreeMap::new();
    for (path, digest) in &placed.files {
        if source::env_like(path) && !files.contains_key(path) {
            let tracked = is_git && git(folder, &["cat-file", "-e", &format!("HEAD:{path}")], &[]).await.is_some();
            if !tracked { continue; }
        }
        then.insert(path, digest);
    }
    files.iter().collect::<BTreeMap<_, _>>() != then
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
    let (folder, entry) = source::listed(home, directory).ok_or("There's no such project here.")?;
    let copy_env = entry.get("copyEnv").and_then(serde_json::Value::as_bool) == Some(true);
    let facts = source::facts(home, directory).await.ok_or("There's no such project here.")?;
    let mut files = BTreeMap::new();
    if !ask.env_only {
        let (working, exec) = working(&folder, facts.git).await?;
        for (path, digest) in working {
            let sent = digest != DELETED && ask.files.get(&path) != Some(&digest);
            let entry = Entry { sent, exec: exec.contains(&path), env: false, digest };
            files.insert(path, entry);
        }
        // What the other computer has that's no longer changed here: put back as its commit has it.
        for path in ask.files.keys() {
            files.entry(path.clone()).or_insert_with(|| Entry { digest: DELETED.into(), sent: false, exec: false, env: false });
        }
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
        files,
    };
    let (making_, bundle_, folder_) = (making.clone(), bundle.clone(), folder.clone());
    let written = tokio::task::spawn_blocking(move || write_pack(&making_, &manifest, bundled.then_some(bundle_.as_path()), &folder_))
        .await.map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(&bundle);
    let (id, size) = match written {
        Ok(made) => made,
        Err(error) => { let _ = std::fs::remove_file(&making); return Err(error.to_string()); }
    };
    if size > MOST {
        let _ = std::fs::remove_file(&making);
        return Err("It's too big to copy (more than 4 GB, leaving out what git ignores).".into());
    }
    std::fs::rename(&making, pack_path(home, &id)).map_err(|error| error.to_string())?;
    std::fs::write(owner_path(home, &id), from).map_err(|error| error.to_string())?;
    Ok(Built { id, size })
}

/// Writes the pack, the same bytes for the same contents: its SHA-256 and size.
fn write_pack(into: &Path, manifest: &Manifest, bundle: Option<&Path>, folder: &Path) -> io::Result<(String, u64)> {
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
    let said = serde_json::to_vec(manifest)?;
    tar.append_data(&mut header(said.len() as u64, 0o644), "manifest.json", said.as_slice())?;
    if let Some(bundle) = bundle {
        let file = File::open(bundle)?;
        let size = file.metadata()?.len();
        tar.append_data(&mut header(size, 0o644), "bundle", file)?;
    }
    for (path, entry) in manifest.files.iter().filter(|(_, entry)| entry.sent) {
        // Reopen without following a link if it changed since we gathered the files.
        let file = kuvo_os::files::open_plain(&folder.join(path))?;
        let size = file.metadata()?.len();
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

/// `len` bytes of pack `id` from `offset`, for `from` (only the computer it was made for).
pub fn chunk(home: &Path, from: &str, id: &str, offset: u64, len: u32) -> io::Result<Vec<u8>> {
    let gone = || io::Error::new(io::ErrorKind::NotFound, "There's no such pack here.");
    if !valid_id(id) { return Err(gone()); }
    let owner = std::fs::read_to_string(owner_path(home, id)).map_err(|_| gone())?;
    if owner.trim() != from { return Err(gone()); }
    let mut file = File::open(pack_path(home, id)).map_err(|_| gone())?;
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
    let result = unpacking(pack, into, &cancel);
    if cancelled(&cancel) {
        clean_unpacked(into);
    }
    result
}

fn unpacking(pack: &Path, into: &Path, cancel: &AtomicBool) -> io::Result<Manifest> {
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
    let mut tar = tar::Archive::new(gz);
    tar.set_preserve_permissions(false);
    for entry in tar.entries()? {
        if cancelled(cancel) { return Err(stopped()); }
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().into_owned();
        let fine = path == "manifest.json" || path == "bundle" || path.strip_prefix("files/").is_some_and(safe_path);
        if !fine || entry.header().entry_type() != tar::EntryType::Regular {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("A pack can't hold {path}.")));
        }
        let at = into.join(&path);
        if cancelled(cancel) { return Err(stopped()); }
        if let Some(parent) = at.parent() { std::fs::create_dir_all(parent)?; }
        if cancelled(cancel) { return Err(stopped()); }
        io::copy(&mut entry, &mut File::create(&at)?)?;
    }
    if cancelled(cancel) { return Err(stopped()); }
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(into.join("manifest.json"))?)?;
    if manifest.format_version != 1 || !manifest.files.keys().all(|path| safe_path(path)) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "A pack from a newer Kuvo Code, or a damaged one."));
    }
    Ok(manifest)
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

fn put_file(from: &Path, to: &Path, exec: bool) -> io::Result<()> {
    if let Some(parent) = to.parent() { std::fs::create_dir_all(parent)?; }
    // (A file, not what a link there points to.)
    if std::fs::symlink_metadata(to).is_ok_and(|meta| !meta.is_file()) { let _ = std::fs::remove_file(to); }
    std::fs::copy(from, to)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(if exec { 0o755 } else { 0o644 }))?;
    }
    #[cfg(not(unix))]
    let _ = exec;
    Ok(())
}

#[cfg(test)]
type ApplyHold = (tokio::sync::mpsc::UnboundedSender<()>, tokio::sync::oneshot::Receiver<()>);

/// (By folder: tests running side by side each hold their own.)
#[cfg(test)]
type Holds = std::sync::Mutex<BTreeMap<PathBuf, ApplyHold>>;
#[cfg(test)]
pub(super) static APPLY_HOLD: Holds = std::sync::Mutex::new(BTreeMap::new());
#[cfg(test)]
pub(super) static UNPACK_HOLD: Holds = std::sync::Mutex::new(BTreeMap::new());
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
/// changed here since it was placed (while the pack came, say): it's left as it is.
/// `cancel` stops it before the project itself is written; from then on `writing` is set and it
/// goes on to the end.
pub async fn apply(pack: &Path, staging: &Path, folder: &Path, placed: Option<&super::model::Placed>, placement: Option<&super::model::Placement>, cancel: Arc<AtomicBool>, writing: Option<Arc<AtomicBool>>) -> Result<Option<Applied>, String> {
    let staged_target = folder.starts_with(staging);
    if cancelled(&cancel) { return Err("The placement was cancelled.".into()); }
    // The placement keeps staging reserved until both blocking jobs finish.
    std::fs::create_dir_all(staging).map_err(|error| error.to_string())?;
    let scratch = tempfile::Builder::new().prefix("unpacked-").tempdir_in(staging)
        .map_err(|error| error.to_string())?;
    let unpacked = scratch.path().to_owned();
    let result = apply_in(pack, unpacked, folder, staged_target, placed, placement, cancel, writing).await;
    // The scratch directory can contain the whole project, even on failure.
    let _ = tokio::task::spawn_blocking(move || drop(scratch)).await;
    result
}

#[allow(clippy::too_many_arguments)]
async fn apply_in(pack: &Path, unpacked: PathBuf, folder: &Path, staged_target: bool, placed: Option<&super::model::Placed>, placement: Option<&super::model::Placement>, cancel: Arc<AtomicBool>, writing: Option<Arc<AtomicBool>>) -> Result<Option<Applied>, String> {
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
            &["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", &bundle, "HEAD"],
        )
        .await?;
    }
    #[cfg(test)]
    held(&FETCHED_HOLD, folder).await;
    if cancelled(&cancel) {
        return Err("The placement was cancelled.".into());
    }
    // (What's there already and goes on as it is, kept aside before git changes the folder.)
    let keep = unpacked.join("keep");
    for (path, entry) in manifest.files.iter().filter(|(_, entry)| !entry.sent && entry.digest != DELETED) {
        if cancelled(&cancel) {
            return Err("The placement was cancelled.".into());
        }
        put_file(&folder.join(path), &keep.join(path), entry.exec).map_err(|_| format!("{path} isn't here as it was: copy it again."))?;
    }
    // (Looked at again just before anything here is written: a session's edits since stay.)
    if let Some(placed) = placed && own_changes(folder, placed).await {
        return Ok(None);
    }
    if cancelled(&cancel) { return Err(stopped().to_string()); }
    if !staged_target && let Some(writing) = &writing {
        writing.store(true, Ordering::SeqCst);
        if cancelled(&cancel) {
            return Err("The placement was cancelled.".into());
        }
    }
    if manifest.git {
        let head = manifest.head.as_deref().ok_or("The copy has no commit.")?;
        if first {
            if !manifest.bundle { return Err("The copy has no commits.".into()); }
            let parent = folder.parent().ok_or("No folder for it.")?;
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            let into = folder.to_string_lossy().into_owned();
            git_long(parent, &["clone", "--quiet", "--no-checkout", &bundle, &into]).await?;
            match manifest.remote.as_deref().or_else(|| placement.and_then(|p| p.remote.as_deref())) {
                Some(remote) => git_long(folder, &["remote", "set-url", "origin", remote]).await?,
                None => git_long(folder, &["remote", "remove", "origin"]).await?,
            };
        }
        let now = git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        if first || now.as_deref() != Some(head) {
            match &manifest.branch {
                Some(branch) => git_long(folder, &["checkout", "--quiet", "--force", "-B", branch, head]).await?,
                None => git_long(folder, &["checkout", "--quiet", "--force", "--detach", head]).await?,
            };
        }
    } else {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    #[cfg(test)]
    held(&APPLY_HOLD, folder).await;
    if staged_target && cancelled(&cancel) { return Err(stopped().to_string()); }
    // Put back as the commit has it (or take away) what's no longer changed there.
    let mut back: BTreeSet<&str> = manifest.files.iter().filter(|(_, entry)| entry.digest == DELETED).map(|(path, _)| path.as_str()).collect();
    for path in previous.into_iter().flat_map(BTreeMap::keys) {
        if manifest.files.get(path).is_none_or(|entry| entry.digest == DELETED) { back.insert(path); }
    }
    for path in back.into_iter().filter(|path| safe_path(path)) {
        let tracked = match manifest.head.as_deref().filter(|_| manifest.git) {
            Some(head) => git(folder, &["cat-file", "-e", &format!("{head}:{path}")], &[]).await.is_some(),
            None => false,
        };
        if tracked {
            git_long(folder, &["checkout", "--quiet", manifest.head.as_deref().unwrap_or("HEAD"), "--", path]).await?;
        } else {
            let _ = std::fs::remove_file(folder.join(path));
        }
    }
    let (folder_, keep_, unpacked_, files) = (folder.to_owned(), keep.clone(), unpacked.clone(), manifest.files.clone());
    let stage_cancel = staged_target.then(|| cancel.clone());
    let mut env_files = placed.map(|p| p.env_files.clone()).unwrap_or_default();
    let (env_files, env_copied, env_kept) = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let (mut copied, mut kept) = (false, Vec::new());
        for (path, entry) in files.iter().filter(|(_, entry)| entry.digest != DELETED) {
            if stage_cancel.as_deref().is_some_and(cancelled) { return Err(stopped()); }
            let from = if entry.sent { unpacked_.join("files").join(path) } else { keep_.join(path) };
            let to = folder_.join(path);
            if entry.env {
                if let Some(digest) = put_env(&folder_, path, &from, env_files.get(path))? {
                    env_files.insert(path.clone(), digest);
                    copied = true;
                } else {
                    kept.push(path.clone());
                }
            } else {
                env_files.remove(path);
                put_file(&from, &to, entry.exec)?;
            }
        }
        Ok((env_files, copied, kept))
    }).await.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
    Ok(Some(Applied {
        placed: super::model::Placed {
            head: manifest.head,
            // The restore loop already put these paths back at HEAD or
            // removed them. Recording those instructions as local differences
            // would block every subsequent refresh, including configuration.
            files: match configuration {
                Some(base) => base.files.clone(),
                None => manifest.files.into_iter().filter(|(_, entry)| !entry.env && entry.digest != DELETED)
                    .map(|(path, entry)| (path, entry.digest)).collect(),
            },
            env_files,
            kept_env: env_kept,
        },
        env_copied,
    }))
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
        assert_eq!(std::fs::read_to_string(folder.join(".env")).unwrap(), "second");
        // Reload just as a restarted computer would.
        let placed: super::super::model::Placed = serde_json::from_value(serde_json::to_value(applied.placed).unwrap()).unwrap();
        std::fs::write(folder.join(".env"), "local").unwrap();
        std::fs::write(source.join("README"), "new").unwrap();
        let refresh = build_copy().await.unwrap();
        let result = apply(&pack_path(home, &refresh.id), &staging, &folder, Some(&placed), None, Arc::default(), None).await.unwrap().unwrap();
        assert_eq!(result.placed.kept_env, [".env"]);
        assert_eq!(result.placed.env_files, placed.env_files);
        assert!(!result.placed.files.contains_key(".env"));
        assert_eq!(std::fs::read_to_string(folder.join(".env")).unwrap(), "local");
        assert_eq!(std::fs::read_to_string(folder.join("README")).unwrap(), "new");

        // An older copy has no saved hash. It must not adopt the other
        // computer's digest while the files differ.
        let mut legacy = result.placed;
        legacy.env_files.clear();
        let kept = apply(&pack_path(home, &refresh.id), &staging, &folder, Some(&legacy), None, Arc::default(), None).await.unwrap().unwrap();
        assert_eq!(kept.placed.kept_env, [".env"]);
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
