use kuvo_os::files as platform;
use std::{
    fs::{self, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
#[cfg(test)]
pub(crate) mod power;

pub(crate) const DRAFT_PREFIX: &str = ".kuvo-write-";

/// A name reserved for the store's unpublished atomic-write drafts.
pub fn is_write_draft(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| name.starts_with(DRAFT_PREFIX))
}

pub(crate) use kuvo_os::files::parent;

/// Remove the drafts in `folder` that no write has finished for `age`: what a writer killed
/// mid-write leaves. A draft is never published, so nothing it held is lost. Returns how many went.
pub fn sweep_drafts(folder: &Path, age: std::time::Duration) -> io::Result<usize> {
    crate::fence::check()?;
    let mut removed = 0;
    for name in list_checked(folder)? {
        if !is_write_draft(&name) {
            continue;
        }
        let draft = folder.join(&name);
        let abandoned = fs::symlink_metadata(&draft).is_ok_and(|meta| {
            meta.is_file()
                && meta
                    .modified()
                    .ok()
                    .and_then(|modified| modified.elapsed().ok())
                    .is_some_and(|elapsed| elapsed >= age)
        });
        if abandoned {
            match platform::remove_file(&draft) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(at("retiring", &draft, error)),
            }
        }
    }
    // (There may be thousands: the folder is flushed once.)
    if removed > 0 {
        sync_ancestry(folder)?;
    }
    Ok(removed)
}

pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at("reading", path, error)),
    }
}

/// Read a record without mistaking an unreadable entry for an absent one.
pub fn read_record<T>(
    path: &Path,
    decode: impl FnOnce(&[u8]) -> io::Result<T>,
) -> io::Result<Option<T>> {
    // (One that's saved for the first time just after the read is there by the look at its name:
    // it's read again. The end is for a name that never reads, not for one that's written often.)
    for _ in 0..100 {
        if let Some(bytes) = read(path)? {
            return decode(&bytes)
                .map(Some)
                .map_err(|error| at("reading", path, error));
        }
        match path.symlink_metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(at("reading", path, error)),
            Ok(meta) if meta.is_file() => {}
            Ok(_) => break,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{} exists but cannot be read", path.display()),
    ))
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    read_record(path, |bytes| {
        serde_json::from_slice(bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    })
}

/// Only reconstructible state may treat a malformed record as missing.
/// An I/O failure still prevents a subsequent save.
pub fn read_state<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    read_record(path, |bytes| {
        Ok(serde_json::from_slice(bytes)
            .inspect_err(|error| eprintln!("Ignoring unreadable state {}: {error}", path.display()))
            .ok())
    })
    .map(Option::flatten)
}

/// The resident recreates these two discovery hints on every start. A torn
/// one names no process. Keep errors reading other process records strict.
pub fn read_process<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match path.file_name().and_then(|name| name.to_str()) {
        // Take a single observation. During startup the name can appear
        // between a failed open and read_record's missing-file check.
        Some("link.pid" | "serve.json") => Ok(read(path)?.and_then(|bytes| serde_json::from_slice(&bytes).ok())),
        _ => read_json(path),
    }
}

pub fn read_text(path: &Path) -> io::Result<Option<String>> {
    read_record(path, |bytes| {
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    })
}

pub fn text_of(path: &Path) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|raw| String::from_utf8_lossy(&raw).into_owned())
}

pub fn list_of(folder: &Path) -> Vec<std::ffi::OsString> {
    list_checked(folder).unwrap_or_default()
}

/// Distinguish a missing directory from one that could not be enumerated.
pub fn list_checked(folder: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    match fs::read_dir(folder) {
        Ok(entries) => entries.map(|entry| entry.map(|entry| entry.file_name())).collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(at("listing", folder, error)),
    }
}

pub fn create_private_dirs(folder: &Path) -> io::Result<()> {
    platform::private_dirs(folder).map_err(|error| at("making private folders at", folder, error))
}

pub fn private_folder(folder: &Path) -> io::Result<()> {
    create_private_dirs(folder)?;
    let real = folder.canonicalize()?;
    if !real.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("{} is not a directory", folder.display()),
        ));
    }
    platform::restrict_folder(&real).map_err(|error| at("restricting", folder, error))
}

/// Every published write seals its contents, its directory entry, and any parent
/// directories it had to create. Call this on a blocking thread for async work.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    publish(path, bytes, None, platform::replace).map_err(|error| at("replacing", path, error))
}

/// `write_atomic`, unless the file says this already.
pub fn write_atomic_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_changed(path, bytes, |_| Ok(()))
}

/// For a repeat that may follow a failed directory sync. The previous atomic
/// writer flushed the bytes before renaming, but the name may still need it.
pub fn write_atomic_confirmed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_changed(path, bytes, sync_parent)
}

fn replace_changed(path: &Path, bytes: &[u8], same: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    if fs::read(path).is_ok_and(|kept| kept == bytes) {
        same(path)
    } else {
        write_atomic(path, bytes)
    }
}

/// Check for outside edits after the draft is flushed, just before replacing the file.
/// This narrows the race with an external writer, which can still write between check and rename.
pub fn write_atomic_checked(
    path: &Path,
    bytes: &[u8],
    check: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    publish(path, bytes, None, |from, to| {
        check()?;
        platform::replace(from, to)
    })
    .map_err(|error| at("replacing", path, error))
}

pub fn write_secret(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = parent(path)?;
    private_folder(folder)?;
    write_atomic(path, bytes)
}

/// `write_atomic_unflushed` for a small restart record that often stays the same.
pub fn write_atomic_unflushed_if_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|kept| kept == bytes) {
        return Ok(());
    }
    write_atomic_unflushed(path, bytes)
}

/// `write_atomic` without flushing to the disk, for what matters only while the computer stays
/// up: a restart of the box keeps it, a power cut may not.
pub fn write_atomic_unflushed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    publish_unflushed(path, bytes, platform::replace)
}

/// An empty log or a private draft. Never truncate an existing writer's output.
pub fn create_empty_unflushed(path: &Path) -> io::Result<()> {
    publish_unflushed(path, &[], platform::publish_new)
}

fn publish_unflushed(
    path: &Path,
    bytes: &[u8],
    publish: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let _change = crate::attachment_changes::publishing(path, bytes);
    let replaced = (|| {
        crate::declarations::kept::written(path, Some(bytes.len() as u64))?;
        crate::fence::check()?;
        let folder = parent(path)?;
        platform::private_dirs(folder)?;
        let mut temp = tempfile::Builder::new()
            .prefix(DRAFT_PREFIX)
            .tempfile_in(folder)?;
        platform::private_file(temp.as_file())?;
        temp.write_all(bytes)?;
        publish(&temp.into_temp_path(), path)
    })();
    replaced.map_err(|error| at("replacing", path, error))
}

/// `write_atomic` for many files of one folder, and names taken out of it, flushed together:
/// each file's draft is written, the drafts are flushed at once, each replaces its file, then
/// the folder is flushed once. Thousands of files each flushed with its folder take minutes.
/// Each file is old or new, never partly written, as with `write_atomic`; which of them are new
/// after a crash before it returns is for the caller's journal to settle. `done` is told of each
/// file replaced or name taken out. The folder's own entry in its parent isn't flushed here.
pub fn write_atomic_batch(
    folder: &Path,
    writes: &[(PathBuf, Vec<u8>)],
    gone: &[PathBuf],
    done: impl FnMut(&Path),
) -> io::Result<()> {
    write_atomic_batch_checked(folder, writes, gone, || Ok(()), done)
}

/// `write_atomic_batch` with a check for outside edits once every draft is flushed, just before
/// the first file is replaced or taken out: one it refuses changes none of them.
pub fn write_atomic_batch_checked(
    folder: &Path,
    writes: &[(PathBuf, Vec<u8>)],
    gone: &[PathBuf],
    check: impl FnOnce() -> io::Result<()>,
    done: impl FnMut(&Path),
) -> io::Result<()> {
    let drafts = draft_batch(folder, folder, writes, gone)?;
    check()?;
    publish_batch(folder, folder, drafts, writes, gone, done)
}

/// Flushed drafts for an optimistic edit. Dropping an uncommitted batch
/// discards it. The caller owns validation and any multi-file journal.
pub struct PreparedBatch {
    staging: PathBuf,
    folder: PathBuf,
    drafts: Vec<tempfile::TempPath>,
    writes: Vec<(PathBuf, Vec<u8>)>,
}

impl PreparedBatch {
    /// Stage in the destination or its parent on the same filesystem. The
    /// latter leaves the directory stamp used to validate a snapshot intact.
    /// The caller seals the existing directory's ancestry before publication.
    pub fn new(staging: &Path, folder: &Path, writes: Vec<(PathBuf, Vec<u8>)>) -> io::Result<Self> {
        if staging != folder && parent(folder)? != staging {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let drafts = draft_batch(staging, folder, &writes, &[])?;
        Ok(Self { staging: staging.into(), folder: folder.into(), drafts, writes })
    }

    pub fn publish(self, done: impl FnMut(&Path)) -> io::Result<()> {
        publish_batch(&self.staging, &self.folder, self.drafts, &self.writes, &[], done)
    }
}

fn draft_batch(
    staging: &Path,
    folder: &Path,
    writes: &[(PathBuf, Vec<u8>)],
    gone: &[PathBuf],
) -> io::Result<Vec<tempfile::TempPath>> {
    crate::fence::check()?;
    for path in writes.iter().map(|(path, _)| path).chain(gone) {
        if parent(path)? != folder {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} is not in {}", path.display(), folder.display())));
        }
    }
    platform::private_dirs(folder).map_err(|error| at("making private folders at", folder, error))?;
    let mut drafts = Vec::with_capacity(writes.len());
    for (path, bytes) in writes {
        crate::declarations::kept::written(path, Some(bytes.len() as u64))?;
        let mut temp = tempfile::Builder::new()
            .prefix(DRAFT_PREFIX)
            .tempfile_in(staging)
            .map_err(|error| at("drafting", path, error))?;
        platform::private_file(temp.as_file()).map_err(|error| at("drafting", path, error))?;
        temp.write_all(bytes).map_err(|error| at("drafting", path, error))?;
        drafts.push(temp.into_temp_path());
    }
    let entries: Vec<(PathBuf, bool)> = drafts.iter().map(|temp| (temp.to_path_buf(), false)).collect();
    if !entries.is_empty() {
        sync_entries(&entries, staging)?;
    }
    Ok(drafts)
}

fn publish_batch(
    staging: &Path,
    folder: &Path,
    drafts: Vec<tempfile::TempPath>,
    writes: &[(PathBuf, Vec<u8>)],
    gone: &[PathBuf],
    mut done: impl FnMut(&Path),
) -> io::Result<()> {
    let _change = writes.iter().find_map(|(path, bytes)| crate::attachment_changes::publishing(path, bytes));
    for (temp, (path, _)) in drafts.into_iter().zip(writes) {
        crate::fence::check()?;
        cut("rename", path)?;
        platform::replace(&temp, path).map_err(|error| at("replacing", path, error))?;
        renamed(&temp, path);
        drop(temp);
        done(path);
    }
    for path in gone {
        crate::fence::check()?;
        match platform::remove_file(path) {
            Ok(()) => removed(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(at("retiring", path, error)),
        }
        done(path);
    }
    hand_over_names(folder)?;
    if staging != folder {
        hand_over_names(staging)?;
    }
    settle([folder])
}

/// Atomically install a record only if no entry is already there.
pub fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    publish(path, bytes, None, platform::publish_new).map_err(|error| at("publishing", path, error))
}

/// A file being built in a private directory. Keep the original handle through
/// write-out so an error reported after a successful write cannot go unnoticed.
pub struct NewPayload {
    path: PathBuf,
    file: fs::File,
}

impl NewPayload {
    pub fn create(stage: &tempfile::TempDir, name: &str) -> io::Result<Self> {
        if Path::new(name).file_name() != Some(std::ffi::OsStr::new(name)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = stage.path().join(name);
        let file = fs::File::create_new(&path)?;
        platform::private_file(&file)?;
        Ok(Self { path, file })
    }

    pub fn file(&self) -> &fs::File {
        &self.file
    }
}

/// Install finished files in a newly claimed folder. The header makes the set visible, so
/// even a cut during its rename must leave every file it describes whole. Only the caller's
/// journal may undo a partial set. No name in the destination can be overwritten.
pub fn publish_new_with_header(
    staging: tempfile::TempDir,
    drafts: Vec<NewPayload>,
    header: &Path,
    bytes: &[u8],
) -> io::Result<()> {
    crate::fence::check()?;
    let folder = parent(header)?;
    if parent(staging.path())? != folder {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for NewPayload { path, file } in &drafts {
        if parent(path)? != staging.path() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        cut("file", path)?;
        platform::write_out_file(file, || {
            #[cfg(test)]
            power::note(|| power::Step::Bytes(path.clone(), fs::read(path).unwrap()));
        }).map_err(|error| at("syncing", path, error))?;
    }
    settle([folder])?;
    // One attachment inventory change spans the whole publication. Taking
    // the read guard a second time could deadlock behind a waiting sweep.
    let _change = crate::attachment_changes::begin();
    for NewPayload { path, file } in drafts {
        crate::fence::check()?;
        drop(file);
        let to = folder.join(path.file_name().unwrap());
        cut("rename", &to)?;
        platform::publish_new_alone(&path, &to)?;
        renamed(&path, &to);
    }
    staging.close()?;
    sync_ancestry(folder)?;
    publish_prepared(header, None, platform::publish_new, platform::private_file, |file| file.write_all(bytes))
}

/// `write_new` for a file that must only ever have one name (the vault's key file, which is
/// refused with a second): moved into place rather than linked, so no draft is left beside it
/// holding the same file.
pub fn write_new_alone(path: &Path, bytes: &[u8]) -> io::Result<()> {
    publish(path, bytes, None, platform::publish_new_alone).map_err(|error| at("publishing", path, error))
}

fn publish(
    path: &Path,
    bytes: &[u8],
    through: Option<&Path>,
    operation: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let _change = crate::attachment_changes::publishing(path, bytes);
    publish_prepared(path, through, operation, platform::private_file, |file| {
        file.write_all(bytes)
    })
}

/// Generate a private file without buffering it in memory. Incomplete output
/// stays in the temporary file and never replaces the destination.
pub fn write_generated(
    path: &Path,
    generate: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    publish_prepared(
        path,
        None,
        platform::replace,
        platform::private_file,
        generate,
    )
    .map_err(|error| at("generating", path, error))
}

/// Stream a private file into a new name, leaving any existing entry in place.
pub fn write_generated_new(
    path: &Path,
    generate: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    publish_prepared(
        path,
        None,
        platform::publish_new,
        platform::private_file,
        generate,
    )
    .map_err(|error| at("generating new file", path, error))
}

/// `write_secret` as a clone of the first of `like` that holds `bytes`, where the disk can.
pub(crate) fn write_like(path: &Path, bytes: &[u8], like: impl Iterator<Item = PathBuf>) -> io::Result<()> {
    let same_size = |file: &PathBuf| fs::symlink_metadata(file).is_ok_and(|found| found.is_file() && found.len() == bytes.len() as u64);
    private_folder(parent(path)?)?;
    let _change = crate::attachment_changes::publishing(path, bytes);
    publish_draft(path, None, platform::replace, |folder| {
        for from in like.filter(same_size) {
            // (The clone is what's read: the other can change meanwhile.)
            if let Ok(mut clone) = draft().make_in(folder, |draft| platform::clone_file(&from, draft))
                && holds(clone.as_file_mut(), bytes).unwrap_or(false)
            {
                return Ok(clone);
            }
        }
        let mut whole = draft().tempfile_in(folder)?;
        platform::private_file(whole.as_file())?;
        whole.write_all(bytes)?;
        Ok(whole)
    })
    .map_err(|error| at("replacing", path, error))
}

/// Compare from the current position through the end, without a second full copy.
pub fn holds(file: &mut fs::File, bytes: &[u8]) -> io::Result<bool> {
    if file.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let mut buffer = [0; 8192];
    for part in bytes.chunks(buffer.len()) {
        let read = &mut buffer[..part.len()];
        file.read_exact(read)?;
        if read != part {
            return Ok(false);
        }
    }
    Ok(file.read(&mut buffer[..1])? == 0)
}

fn draft() -> tempfile::Builder<'static, 'static> {
    let mut draft = tempfile::Builder::new();
    draft.prefix(DRAFT_PREFIX);
    draft
}

fn publish_prepared(
    path: &Path,
    through: Option<&Path>,
    operation: impl FnOnce(&Path, &Path) -> io::Result<()>,
    prepare: impl FnOnce(&fs::File) -> io::Result<()>,
    generate: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    publish_draft(path, through, operation, |folder| {
        let mut temp = draft().tempfile_in(folder)?;
        prepare(temp.as_file())?;
        generate(temp.as_file_mut())?;
        Ok(temp)
    })
}

fn publish_draft(
    path: &Path,
    through: Option<&Path>,
    operation: impl FnOnce(&Path, &Path) -> io::Result<()>,
    make: impl FnOnce(&Path) -> io::Result<tempfile::NamedTempFile>,
) -> io::Result<()> {
    crate::fence::check()?;
    let folder = parent(path)?;
    if let Some(through) = through {
        check_ancestor(folder, through)?;
    }
    platform::private_dirs(folder)?;
    let mut temp = make(folder)?;
    temp.flush()?;
    crate::declarations::kept::written(path, Some(temp.as_file().metadata()?.len()))?;
    cut("file", path)?;
    settle_file(temp.as_file(), temp.path())?;
    // Close the writable handle before replacement. TempPath cleans up the
    // draft if publishing fails, or unlinks the source of a new hard link.
    let temp = temp.into_temp_path();
    cut("rename", path)?;
    #[cfg(debug_assertions)]
    crate::sqlite::stop_for_test(&folder.to_string_lossy(), "draft");
    operation(&temp, path)?;
    renamed(&temp, path);
    drop(temp);
    // A caller may have made the directory (or a lock may have made it)
    // before entering this helper. Existence is not evidence of durability.
    sync_ancestry(folder)
}

fn existing_ancestor(mut folder: &Path) -> io::Result<&Path> {
    loop {
        match fs::metadata(folder) {
            Ok(meta) if meta.is_dir() => return Ok(folder),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    folder.display().to_string(),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => folder = parent(folder)?,
            Err(error) => return Err(error),
        }
    }
}

pub fn replace_synced(from: &Path, to: &Path) -> io::Result<()> {
    crate::declarations::kept::written(to, None)?;
    crate::fence::check()?;
    platform::replace(from, to).map_err(|error| at("moving", from, error))?;
    renamed(from, to);
    sync_parent(to)?;
    if parent(from)? != parent(to)? {
        sync_parent(from)?;
    }
    Ok(())
}

/// Restore a link in a private staged tree before publishing the directory.
pub fn restore_symbolic_link(path: &Path, relative: &Path, directory: bool) -> io::Result<()> {
    if relative.has_root() || relative.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a relative link",
        ));
    }
    platform::symlink(relative, path, directory)?;
    sync_parent(path)
}

pub fn restore_hard_link(path: &Path, target: &Path) -> io::Result<()> {
    link_synced(target, path)
}

/// Publish a staged Mac entry without replacing an entry that appeared at its destination.
#[cfg(target_os = "macos")]
pub fn place_mac_entry(from: &Path, to: &Path) -> io::Result<()> {
    platform::place_exclusive(from, to).map_err(|error| at("placing", to, error))?;
    sync_parent(to)?;
    if parent(from)? != parent(to)? {
        sync_parent(from)?;
    }
    Ok(())
}

/// Exchange the entries themselves in one operation, including a link and a directory.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn exchange_entries(from: &Path, to: &Path) -> io::Result<()> {
    platform::exchange(from, to).map_err(|error| at("exchanging", to, error))?;
    sync_parent(to)?;
    if parent(from)? != parent(to)? {
        sync_parent(from)?;
    }
    Ok(())
}

/// Retire a file or link without following it. Missing entries are already retired.
pub fn remove_file_synced(path: &Path) -> io::Result<()> {
    remove_synced(path, platform::remove_file)
}

/// Retire a directory tree without following its links.
pub fn remove_tree_synced(path: &Path) -> io::Result<()> {
    remove_synced(path, platform::remove_tree)
}

/// What a deletion had to leave, and why.
#[derive(Debug)]
pub struct Stays {
    /// It alone, or the folder that has all that stays.
    pub path: PathBuf,
    pub error: io::Error,
}

impl std::fmt::Display for Stays {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} stays: {}", self.path.display(), self.error)
    }
}

impl From<Stays> for io::Error {
    fn from(stays: Stays) -> Self {
        Self::new(stays.error.kind(), stays.to_string())
    }
}

/// Deletes a folder (or a file) that's all Kuvo's, without following its links: what can't go doesn't
/// keep the rest, and what's only closed to writing is opened first. Where a program still writes in it,
/// or on Windows holds something in it open, it's tried again until `until`.
pub fn erase_tree(path: &Path, until: std::time::Instant) -> Result<(), Stays> {
    let stays = |error| Stays { path: path.to_owned(), error };
    crate::fence::check().map_err(stays)?;
    loop {
        let mut left = Erasing::default();
        left.erase(path);
        let Some(left_there) = left.stays else {
            removed(path);
            return existing_ancestor(parent(path).map_err(stays)?).and_then(sync_ancestry).map_err(stays);
        };
        if !left.may_pass || std::time::Instant::now() >= until {
            return Err(left_there);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[derive(Default)]
struct Erasing {
    stays: Option<Stays>,
    /// Whether some of it may go later: something was written there meanwhile, or is open.
    may_pass: bool,
    count: usize,
}

impl Erasing {
    fn erase(&mut self, path: &Path) {
        let gone = |done: &io::Result<()>| done.as_ref().map_or_else(|error| error.kind() == io::ErrorKind::NotFound, |()| true);
        // (Whole, which is quick, and part by part only where that stopped.)
        if gone(&platform::remove_tree_once(path)) {
            return;
        }
        // (Where it can't be opened, deleting it says why.)
        let _ = platform::let_delete(path);
        if !fs::symlink_metadata(path).is_ok_and(|info| platform::plain_directory(path, &info)) {
            let done = platform::remove_tree_once(path);
            if !gone(&done)
                && let Err(error) = done
            {
                self.left(path, error);
            }
            return;
        }
        let before = self.count;
        match fs::read_dir(path) {
            Ok(entries) => entries.flatten().for_each(|entry| self.erase(&entry.path())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => self.left(path, error),
        }
        let done = fs::remove_dir(path);
        if self.count == before
            && !gone(&done)
            && let Err(error) = done
        {
            self.left(path, error);
        }
    }

    fn left(&mut self, path: &Path, error: io::Error) {
        self.count += 1;
        self.may_pass |= cfg!(windows) || error.kind() == io::ErrorKind::DirectoryNotEmpty;
        match &mut self.stays {
            None => self.stays = Some(Stays { path: path.to_owned(), error }),
            Some(stays) => {
                while !path.starts_with(&stays.path) && stays.path.pop() {}
            }
        }
    }
}

pub fn remove_empty_dir_synced(path: &Path) -> io::Result<()> {
    remove_synced(path, |path| fs::remove_dir(path))
}

fn remove_synced(path: &Path, remove: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    crate::fence::check()?;
    match remove(path) {
        Ok(()) => {
            removed(path);
            sync_parent(path)
        }
        // An earlier attempt may have unlinked the name but failed its barrier.
        // Seal the nearest surviving parent even when the name is already absent.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            sync_ancestry(existing_ancestor(parent(path)?)?)
        }
        Err(error) => Err(at("retiring", path, error)),
    }
}

pub fn sync_parent(file: &Path) -> io::Result<()> {
    sync_ancestry(parent(file)?)
}

/// Seal existing directories as well as new ones. An existing name is not
/// proof that an earlier writer completed its publication barrier.
/// On Unix an unreadable ancestor is a refusal, not a successful barrier.
/// One above the save's own that this process settled, and that is unchanged
/// since, is on the disk already: most saves change no name up there.
fn sync_ancestry(folder: &Path) -> io::Result<()> {
    let absolute = std::path::absolute(folder)?;
    let real = absolute.canonicalize()?;
    let mut seen = std::collections::BTreeSet::new();
    let mut synced = Vec::new();
    let mut branch = |root: &Path| -> io::Result<()> {
        for ancestor in root.ancestors() {
            if seen.insert(ancestor.to_owned()) {
                let stamp = settled::stamp(ancestor);
                if *ancestor != *real && stamp.as_ref().is_some_and(|stamp| settled::unchanged(ancestor, stamp)) {
                    #[cfg(test)]
                    power::note(|| power::Step::Kept(ancestor.to_owned()));
                    continue;
                }
                hand_over_names(ancestor)?;
                synced.push((ancestor.to_owned(), stamp));
            }
        }
        Ok(())
    };
    branch(&real)?;
    // A lexical parent can contain the entry of a directory alias, separate
    // from the path it points to. Seal those entries too.
    if absolute != real {
        for ancestor in absolute.ancestors().skip(1) {
            branch(&ancestor.canonicalize()?)?;
        }
    }
    settle(synced.iter().map(|(folder, _)| folder.as_path()))?;
    settled::note(synced);
    Ok(())
}

/// The folders this process settled, as they were just before.
mod settled {
    use super::platform::{self, FileStamp};
    use std::{
        collections::HashMap,
        path::{Path, PathBuf},
        sync::{LazyLock, Mutex, PoisonError},
        time::SystemTime,
    };

    /// (Those above the saves' own folders, so a few. Starting over only settles them once more.)
    const MOST: usize = 512;
    static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, FileStamp>>> = LazyLock::new(Mutex::default);

    /// A folder as it is, where a name changed in it from here on would show: none for one that
    /// changed a moment ago, as a second change can carry the same time.
    pub(super) fn stamp(folder: &Path) -> Option<FileStamp> {
        // (Windows has no flush of a folder to save.)
        if cfg!(windows) {
            return None;
        }
        let now = SystemTime::now();
        platform::file_stamp(folder).ok().filter(|stamp| stamp.predates_scan(now))
    }

    pub(super) fn unchanged(folder: &Path, stamp: &FileStamp) -> bool {
        FOLDERS.lock().unwrap_or_else(PoisonError::into_inner).get(folder) == Some(stamp)
    }

    pub(super) fn note(folders: Vec<(PathBuf, Option<FileStamp>)>) {
        let mut kept = FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
        for (folder, stamp) in folders {
            if let Some(stamp) = stamp {
                if kept.len() >= MOST {
                    kept.clear();
                }
                kept.insert(folder, stamp);
            }
        }
    }
}

/// Re-seal either the current file or its absence, for a no-op retry.
pub fn seal_state(path: &Path) -> io::Result<()> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => seal_file(path),
        Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            sync_ancestry(existing_ancestor(parent(path)?)?)
        }
        Err(error) => Err(error),
    }
}

/// Re-seal a file that already has the intended bytes, e.g. an idempotent
/// retry after a failed post-publication barrier. A visible name alone is
/// not a receipt.
pub fn seal_file(path: &Path) -> io::Result<()> {
    sync_file(path)?;
    sync_parent(path)
}

/// A matching payload may be left over from a save that failed after
/// installation. Seal its name before replacing inline data with a reference.
pub fn seal_matching_file(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    if !holds(&mut open_payload(path)?, bytes)? {
        return Ok(false);
    }
    seal_file(path)?;
    Ok(true)
}

/// Publish a hard link to a previously sealed payload, and seal its destination
/// before a record may refer to it. Failed publication may leave an orphan.
pub fn link_synced(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    sync_parent(to)
}

/// Seal a staged import from its leaves to a chosen ancestor. Links are
/// preserved as directory entries and their targets are never opened.
pub fn sync_tree(root: &Path, through: &Path) -> io::Result<()> {
    let folder = parent(root)?;
    check_ancestor(folder, through)?;
    let mut entries = Vec::new();
    gather(root, fs::symlink_metadata(root)?, &mut entries)?;
    sync_entries(&entries, folder)?;
    sync_directories(folder, through)
}

/// Each entry (a path, and whether it's a folder) on the disk `disk` is on: several handed to
/// the disk at once when there are many, as each waits on it, then waited for together.
pub fn sync_entries(entries: &[(PathBuf, bool)], disk: &Path) -> io::Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let one = |(path, folder): &(PathBuf, bool)| -> io::Result<()> {
        platform::write_out(path, *folder).map_err(|error| at("syncing", path, error))?;
        #[cfg(test)]
        power::note(|| if *folder { power::Step::Names(path.clone()) } else { power::Step::Bytes(path.clone(), fs::read(path).unwrap()) });
        Ok(())
    };
    // (They wait for the disk, not a processor: a small computer has as much from it.)
    let threads = std::thread::available_parallelism().map_or(8, |count| count.get().clamp(8, 16));
    if entries.len() < 64 {
        entries.iter().try_for_each(one)?;
    } else {
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    scope.spawn(|| {
                        while let Some(entry) = entries.get(next.fetch_add(1, Ordering::Relaxed)) {
                            one(entry)?;
                        }
                        Ok(())
                    })
                })
                .collect();
            workers.into_iter().try_for_each(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("a flush stopped")))
            })
        })?;
    }
    settle([disk])
}

/// `sync_tree` for a large tree: the whole file system flushed in one call where it can be, as
/// thousands of small files each waiting for the disk take minutes.
pub fn sync_large_tree(root: &Path, through: &Path) -> io::Result<()> {
    if !platform::sync_file_system(root).map_err(|error| at("syncing", root, error))? {
        return sync_tree(root, through);
    }
    let folder = parent(root)?;
    check_ancestor(folder, through)?;
    sync_directories(folder, through)
}

/// Every file and folder of a tree, its links left as they are.
pub fn gather(path: &Path, meta: Metadata, entries: &mut Vec<(PathBuf, bool)>) -> io::Result<()> {
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            gather(&entry.path(), fs::symlink_metadata(entry.path())?, entries)?;
        }
        entries.push((path.to_owned(), true));
        Ok(())
    } else if meta.is_file() {
        entries.push((path.to_owned(), false));
        Ok(())
    } else if meta.file_type().is_symlink() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a file, directory or link", path.display()),
        ))
    }
}

/// Flush a directory and its ancestors using the platform's directory policy.
pub fn sync_folder_through(folder: &Path, through: &Path) -> io::Result<()> {
    check_ancestor(folder, through)?;
    sync_directories(folder, through)
}

pub fn sync_file_through(file: &Path, through: &Path) -> io::Result<()> {
    let folder = parent(file)?;
    check_ancestor(folder, through)?;
    sync_file(file)?;
    sync_directories(folder, through)
}

/// A write whose caller names its expected ancestor; even that ancestor's
/// own entry is sealed. The ancestor check guards against a misplaced write.
pub fn write_atomic_through(path: &Path, bytes: &[u8], through: &Path) -> io::Result<()> {
    publish(path, bytes, Some(through), platform::replace)
        .map_err(|error| at("replacing", path, error))
}

fn sync_file(path: &Path) -> io::Result<()> {
    cut("file", path)?;
    platform::open_for_sync(path)
        .and_then(|file| settle_file(&file, path))
        .map_err(|error| at("syncing", path, error))
}

fn check_ancestor(folder: &Path, through: &Path) -> io::Result<()> {
    if !through.as_os_str().is_empty()
        && (folder.ancestors().any(|ancestor| ancestor == through)
            || (through == Path::new(".") && folder.is_relative()))
    {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the sync must stop at a parent of the file",
        ))
    }
}

/// A folder's names handed to its disk, which keeps them once `settle` has waited for it.
fn hand_over_names(folder: &Path) -> io::Result<()> {
    cut("directory", folder)?;
    platform::sync_dir(folder).map_err(|error| at("syncing", folder, error))?;
    #[cfg(test)]
    power::note(|| power::Step::Names(folder.to_owned()));
    Ok(())
}

/// The disks `paths` are on keep everything they were handed. Once, after all of a save's folders:
/// on a Mac waiting for the disk costs milliseconds, and once covers them all.
fn settle<'a>(paths: impl IntoIterator<Item = &'a Path>) -> io::Result<()> {
    let _waited = platform::settle_disks(paths)
        .map_err(|error| io::Error::new(error.kind(), format!("settling the disk: {error}")))?;
    #[cfg(test)]
    power::note(|| power::Step::Settled(_waited.into_iter().map(Path::to_owned).collect()));
    Ok(())
}

/// A file's own whole flush: its disk keeps its bytes.
fn settle_file(file: &fs::File, path: &Path) -> io::Result<()> {
    platform::note_wait(path);
    file.sync_all()?;
    #[cfg(test)]
    {
        power::note(|| power::Step::Bytes(path.to_owned(), fs::read(path).unwrap()));
        power::note(|| power::Step::Settled(vec![parent(path).unwrap().to_owned()]));
    }
    Ok(())
}

// Names changed, noted for the tests of a power cut.
fn renamed(_from: &Path, _to: &Path) {
    #[cfg(test)]
    power::note(|| power::Step::Renamed(_from.to_owned(), _to.to_owned()));
}

fn removed(_path: &Path) {
    #[cfg(test)]
    power::note(|| power::Step::Removed(_path.to_owned()));
}

fn sync_directories(mut folder: &Path, through: &Path) -> io::Result<()> {
    let mut folders = vec![];
    loop {
        hand_over_names(folder)?;
        folders.push(folder);
        if folder == through {
            return settle(folders);
        }
        folder = parent(folder)?;
    }
}

pub(crate) fn at(action: &str, path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{action} {}: {error}", path.display()),
    )
}

pub use kuvo_os::files::FileStamp;

pub fn file_stamp(path: &Path) -> io::Result<Option<FileStamp>> {
    match platform::file_stamp(path) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at("reading the file stamp of", path, error)),
    }
}

/// Open a managed payload without following its leaf or reading a file shared
/// with another path through a hard link.
pub fn open_payload(path: &Path) -> io::Result<fs::File> {
    platform::open_payload(path).map_err(|error| at("opening managed file", path, error))
}

pub fn opened_file_stamp(file: &fs::File) -> io::Result<FileStamp> {
    platform::opened_file_stamp(file)
}

/// COMPAT(2027-03-11): Copy a legacy Mac entry into private staging, preserving modes and links.
/// The source is left in place. The caller owns the unpublished staging tree.
/// Goes when all supported peers, clients and rollback releases use the replacement.
#[cfg(target_os = "macos")]
pub fn clone_mac_entry(
    from: &Path,
    to: &Path,
    allow_copy: bool,
    run: impl Fn(&mut std::process::Command) -> io::Result<std::process::Output>,
) -> io::Result<()> {
    use std::process::{Command, Stdio};

    create_private_dirs(parent(to)?)?;
    let copy = |options| {
        run(Command::new("/bin/cp")
            .env_clear()
            .arg(options)
            .arg(from)
            .arg(to)
            .stdin(Stdio::null()))
    };
    let mut output = copy("-cRPp")?;
    if !output.status.success() && allow_copy {
        remove_tree_synced(to)?;
        output = copy("-RPp")?;
    }
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "staging {}: {}",
            from.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Rewrite a regular file in a private Mac staging tree with its existing mode.
#[cfg(target_os = "macos")]
pub fn rewrite_mac_entry(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let entry = fs::symlink_metadata(path)?;
    if !entry.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular staged file",
        ));
    }
    let mode = entry.permissions().mode() & 0o777;
    publish_prepared(
        path,
        None,
        platform::replace,
        |file| file.set_permissions(fs::Permissions::from_mode(mode)),
        |file| file.write_all(bytes),
    )
    .map_err(|error| at("rewriting", path, error))
}

/// Replace the target of a symlink in a private Mac staging tree.
#[cfg(target_os = "macos")]
pub fn repoint_mac_link(path: &Path, target: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a staged symlink",
        ));
    }
    let draft = tempfile::Builder::new()
        .prefix(DRAFT_PREFIX)
        .tempdir_in(parent(path)?)?;
    let link = draft.path().join("link");
    std::os::unix::fs::symlink(target, &link).map_err(|error| at("repointing", path, error))?;
    replace_synced(&link, path)?;
    draft.close()?;
    sync_parent(path)
}

/// Seal a byte range in a private staging file. The caller serializes access
/// and publishes progress separately, after this write has reached disk.
pub fn write_staged_range(path: &Path, offset: u64, bytes: &[u8]) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};

    let write = || {
        crate::fence::check()?;
        let mut file = open_staged(path)?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(bytes)?;
        settle_file(&file, path)?;
        sync_parent(path)
    };
    write().map_err(|error| at("staging bytes in", path, error))
}

/// Seal a line in a private append-only staging journal. An interrupted
/// write can leave at most a partial last line, which the next append drops.
pub fn append_staged_line(path: &Path, complete_length: u64, line: &[u8]) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};

    let write = || {
        crate::fence::check()?;
        let mut file = open_staged(path)?;
        let length = file.metadata()?.len();
        if length < complete_length {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "staging journal was shortened",
            ));
        }
        if length > complete_length {
            file.set_len(complete_length)?;
        }
        file.seek(SeekFrom::Start(complete_length))?;
        crate::declarations::kept::written(path, Some(complete_length + line.len() as u64))?;
        file.write_all(line)?;
        platform::note_added(path, line.len());
        cut("file", path)?;
        settle_file(&file, path)?;
        sync_parent(path)
    };
    write().map_err(|error| at("adding a journal entry to", path, error))
}

/// `append_staged_line` without flushing to the disk, for what's told again if a power cut takes
/// it: after one, the file may end anywhere, or in something else than what was written.
pub fn append_unflushed(path: &Path, complete_length: u64, line: &[u8]) -> io::Result<()> {
    use std::io::{Seek, SeekFrom};

    let write = || {
        crate::fence::check()?;
        platform::private_dirs(parent(path)?)?;
        let mut file = open_staged(path)?;
        let length = file.metadata()?.len();
        if length < complete_length {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the journal was shortened"));
        }
        if length > complete_length {
            file.set_len(complete_length)?;
        }
        file.seek(SeekFrom::Start(complete_length))?;
        crate::declarations::kept::written(path, Some(complete_length + line.len() as u64))?;
        platform::note_added(path, line.len());
        file.write_all(line)
    };
    write().map_err(|error| at("adding a journal entry to", path, error))
}

/// Return the complete newline-delimited prefix; only a final unterminated
/// record can be discarded. Readers still validate every complete record.
pub fn complete_journal_prefix(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |at| at + 1);
    &bytes[..end]
}

/// Append a line to a journal owned by one serialized writer. The caller's
/// offset advances only after the content and namespace barriers succeed; a
/// retry truncates only the unacknowledged suffix.
pub fn append_journal_line(path: &Path, offset: &mut u64, line: &[u8]) -> io::Result<()> {
    if line.last() != Some(&b'\n') || line[..line.len() - 1].contains(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected one complete journal line",
        ));
    }
    append_staged_line(path, *offset, line)?;
    *offset += line.len() as u64;
    Ok(())
}

/// Append when the serialized writer does not keep its own offset. Read only
/// the tail in the normal case; after an interrupted write, find the last
/// newline without allocating the whole journal.
pub fn append_journal_record(path: &Path, line: &[u8]) -> io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut offset = match fs::File::open(path) {
        Ok(mut file) => {
            let mut end = file.metadata()?.len();
            let mut buffer = [0u8; 8192];
            loop {
                if end == 0 {
                    break 0;
                }
                let count = end.min(buffer.len() as u64) as usize;
                let start = end - count as u64;
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut buffer[..count])?;
                if let Some(at) = buffer[..count].iter().rposition(|&byte| byte == b'\n') {
                    break start + at as u64 + 1;
                }
                end = start;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(at("reading journal", path, error)),
    };
    append_journal_line(path, &mut offset, line)
}

fn open_staged(path: &Path) -> io::Result<fs::File> {
    match fs::symlink_metadata(path) {
        Ok(entry) if entry.is_file() => fs::OpenOptions::new().write(true).open(path),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular staging file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            write_new(path, &[])?;
            fs::OpenOptions::new().write(true).open(path)
        }
        Err(error) => Err(error),
    }
}

#[cfg(not(test))]
#[inline]
fn cut(_: &str, _: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    pub(crate) static DIRECTORY_SYNCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CUT: std::cell::RefCell<Option<(&'static str, PathBuf, io::ErrorKind)>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn fail_next(step: &'static str, path: &Path, kind: io::ErrorKind) {
    CUT.with(|fault| *fault.borrow_mut() = Some((step, path.to_owned(), kind)));
}

#[cfg(test)]
fn cut(step: &str, path: &Path) -> io::Result<()> {
    if step == "directory" {
        DIRECTORY_SYNCS.set(DIRECTORY_SYNCS.get() + 1);
    }
    CUT.with(|fault| {
        let mut fault = fault.borrow_mut();
        if let Some((_, _, kind)) = fault.take_if(|(at, file, _)| *at == step && file == path) {
            Err(io::Error::new(kind, "injected storage failure"))
        } else {
            Ok(())
        }
    })
}

#[cfg(test)]
mod durability_scenarios {
    use super::*;

    fn fail(step: &'static str, path: &Path) {
        fail_next(step, path, io::ErrorKind::Other);
    }

    #[test]
    fn one_open_transcript_keeps_its_seal_when_a_sibling_is_published() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("ses_live");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("messages.sqlite");
        let batch = crate::sqlite::WalBatch::default();
        let open = || crate::sqlite::open_wal_in_batch(
            &path, std::time::Duration::ZERO, "transcript",
            &[|db| db.execute_batch("CREATE TABLE messages(id INTEGER PRIMARY KEY)")],
            Some(&batch),
        ).unwrap();
        let db = open();
        db.execute("INSERT INTO messages VALUES (1)", []).unwrap();
        batch.keep_progress(&path, db);
        write_atomic(&folder.join("agent.json"), b"{}").unwrap();
        DIRECTORY_SYNCS.set(0);
        let db = open();
        assert_eq!(db.total_changes(), 1, "the conversation still owns the open file");
        assert_eq!(DIRECTORY_SYNCS.get(), 0);
    }

    #[test]
    fn streaming_reopens_seal_the_session_once_and_again_when_its_files_change() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().canonicalize().unwrap().join("agents/sessions/ses_stream");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("messages-v1.sqlite");
        let batch = crate::sqlite::WalBatch::default();
        let open = || crate::sqlite::open_wal_in_batch(
            &path, std::time::Duration::ZERO, "transcript",
            &[|db| db.execute_batch("CREATE TABLE message(id INTEGER PRIMARY KEY)")],
            Some(&batch),
        );
        let append = |id: i64| {
            let db = open().unwrap();
            db.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true).unwrap();
            db.execute("INSERT INTO message VALUES (?)", [id]).unwrap();
        };
        // The first commit creates the WAL. Reopen with that name in place.
        append(0);
        // (Past the clock tick in which a change wouldn't show.)
        std::thread::sleep(std::time::Duration::from_millis(50));
        append(1);
        DIRECTORY_SYNCS.set(0);
        for id in 2..=20 {
            append(id);
        }
        assert_eq!(DIRECTORY_SYNCS.get(), 0, "the names on the disk are the ones it was sealed with");

        // A writer that closes the database cleanly takes its WAL away: the next one's name is
        // sealed before its commit is confirmed.
        let wal = folder.join("messages-v1.sqlite-wal");
        assert!(wal.exists());
        drop(open().unwrap());
        assert!(!wal.exists());
        #[cfg(unix)]
        {
            let steps = power::record(|| append(21));
            // (Those above it can be on the disk already, settled as it was first sealed.)
            assert!(steps.contains(&power::Step::Names(folder.clone())));
            assert!(folder.ancestors().all(|folder| [power::Step::Names(folder.to_owned()), power::Step::Kept(folder.to_owned())].iter().any(|step| steps.contains(step))));
            assert_eq!(steps.last().map(power::Step::settles), Some(true));
        }
        #[cfg(not(unix))]
        append(21);

        // Restart without the shared memory index or a clean shutdown checkpoint.
        drop(batch);
        fs::remove_file(folder.join("messages-v1.sqlite-shm")).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        let kept: i64 = db.query_row("SELECT count(*) FROM message", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, 22);
    }

    #[test]
    fn a_replaced_session_or_failed_barrier_must_seal_its_ancestors_again() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let folder = root.join("sessions/ses_stream");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("messages-v1.sqlite");
        let batch = crate::sqlite::WalBatch::default();
        let open = || crate::sqlite::open_wal_in_batch(
            &path, std::time::Duration::ZERO, "transcript", &[], Some(&batch),
        );
        drop(open().unwrap());
        fs::rename(&folder, root.join("moved")).unwrap();
        fs::create_dir(&folder).unwrap();
        for _ in 0..2 {
            fail("directory", &root.join("sessions"));
            assert!(open().is_err());
        }
        drop(open().unwrap());
    }

    #[test]
    fn precreated_parent_is_sealed_before_acknowledgement() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let file = root.join("any/new/store");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fail("directory", &root.join("any"));
        assert!(write_atomic(&file, b"new").is_err());
        write_atomic(&file, b"new").unwrap();
        assert_eq!(fs::read(file).unwrap(), b"new");
    }

    /// Saves of every kind, each cut after each of its steps.
    #[cfg(unix)]
    #[test]
    fn no_confirmed_save_is_lost_or_torn_by_a_power_cut() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let folder = root.join("sessions/ses_new");
        let file = folder.join("record");

        let steps = power::record(|| write_atomic(&file, b"old").unwrap());
        power::check_each_is_needed(&steps, &file, None, Some(b"old"));
        let steps = power::record(|| write_atomic(&file, b"new").unwrap());
        power::check_each_is_needed(&steps, &file, Some(b"old"), Some(b"new"));
        #[cfg(target_os = "macos")]
        {
            // Waiting for another volume's disk keeps nothing here.
            let mut elsewhere = steps.clone();
            *elsewhere.last_mut().unwrap() = power::Step::Settled(vec!["/dev".into()]);
            assert!(power::check(&elsewhere, &file, Some(b"old"), Some(b"new")).is_err());
        }

        let other = root.join("record");
        let steps = power::record(|| replace_synced(&file, &other).unwrap());
        power::check(&steps, &file, Some(b"new"), None).unwrap();
        // (Its bytes are settled already: a move hands over only names.)
        let steps = [vec![power::Step::Bytes(file.clone(), b"new".to_vec()), power::Step::Settled(vec![root.clone()])], steps].concat();
        power::check(&steps, &other, None, Some(b"new")).unwrap();

        let steps = power::record(|| remove_file_synced(&other).unwrap());
        power::check_each_is_needed(&steps, &other, Some(b"new"), None);

        let (one, two) = (folder.join("one"), folder.join("two"));
        write_atomic(&two, b"2").unwrap();
        let steps = power::record(|| {
            write_atomic_batch(&folder, &[(one.clone(), b"1".to_vec())], std::slice::from_ref(&two), |_| ()).unwrap();
            // (The folder's own name is its caller's to keep.)
            sync_folder_through(&root, Path::new("/")).unwrap();
            sync_folder_through(&root.join("sessions"), &root).unwrap();
        });
        power::check(&steps, &one, None, Some(b"1")).unwrap();
        power::check(&steps, &two, Some(b"2"), None).unwrap();

        let journal = root.join("any/log.jsonl");
        append_journal_record(&journal, b"first\n").unwrap();
        let steps = power::record(|| append_journal_record(&journal, b"second\n").unwrap());
        assert!(steps.contains(&power::Step::Bytes(journal.clone(), b"first\nsecond\n".to_vec())));
        assert_eq!(steps.last().map(power::Step::settles), Some(true));

        let alias = root.join("aliases/here");
        fs::create_dir(root.join("aliases")).unwrap();
        std::os::unix::fs::symlink(&folder, &alias).unwrap();
        let steps = power::record(|| write_atomic(&alias.join("record"), b"new").unwrap());
        // (The alias's own name is kept too, in the folder it's in.)
        assert!(steps.contains(&power::Step::Names(root.join("aliases"))));
        assert_eq!(steps.last().map(power::Step::settles), Some(true));
    }

    /// The folders above a save's own are settled once, and again once a name in one changed.
    #[cfg(unix)]
    #[test]
    fn a_folder_unchanged_since_it_was_settled_isnt_settled_again() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let file = root.join("any/record");
        let save = |bytes: &[u8]| power::record(|| write_atomic(&file, bytes).unwrap());
        // (A folder that changed a moment ago is settled each time: its time can't tell yet.)
        let aged = || std::thread::sleep(std::time::Duration::from_millis(50));
        fs::create_dir(root.join("any")).unwrap();
        aged();
        fail("directory", &root);
        assert!(write_atomic(&file, b"0").is_err());
        let first = save(b"1");
        assert!(first.contains(&power::Step::Names(root.clone())), "a save that failed settled nothing");
        let second = save(b"2");
        assert!(second.contains(&power::Step::Kept(root.clone())) && !second.contains(&power::Step::Names(root.clone())));
        assert!(second.contains(&power::Step::Names(root.join("any"))));
        power::check_each_is_needed(&second, &file, Some(b"1"), Some(b"2"));

        // The folder itself, moved away and put back by someone who settled nothing.
        fs::rename(root.join("any"), root.join("away")).unwrap();
        fs::rename(root.join("away"), root.join("any")).unwrap();
        aged();
        let third = save(b"3");
        assert!(third.contains(&power::Step::Names(root.clone())));
        power::check(&third, &file, Some(b"2"), Some(b"3")).unwrap();
        assert!(save(b"4").contains(&power::Step::Kept(root)));
    }

    #[cfg(unix)]
    #[test]
    fn a_restart_publishes_only_a_changed_build_without_waiting_for_the_disk() {
        use std::os::unix::fs::MetadataExt;
        let run = tempfile::tempdir().unwrap();
        let path = run.path().join("link.version");
        let publish = |build: &[u8]| {
            assert!(power::record(|| write_atomic_unflushed_if_changed(&path, build).unwrap()).is_empty());
            assert_eq!(fs::read(&path).unwrap(), build);
            fs::metadata(&path).unwrap().ino()
        };
        let first = publish(b"first");
        assert_eq!(publish(b"first"), first);
        assert_ne!(publish(b"next"), first);
    }

    /// A save that waits for nothing may be lost, and even leave half a file.
    #[cfg(unix)]
    #[test]
    fn a_save_that_skips_the_disk_is_not_taken_for_one_that_is_kept() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().canonicalize().unwrap().join("record");
        let steps = power::record(|| write_atomic_unflushed(&file, b"new").unwrap());
        assert_eq!(steps, []);
        assert!(power::check(&steps, &file, None, Some(b"new")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_alias_is_sealed_along_with_its_target() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let aliases = root.join("aliases");
        let target = root.join("target");
        fs::create_dir(&aliases).unwrap();
        fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, aliases.join("here")).unwrap();
        let file = aliases.join("here/record");
        fail("directory", &aliases);
        assert!(write_atomic(&file, b"new").is_err());
        write_atomic(&file, b"new").unwrap();
        assert_eq!(fs::read(file).unwrap(), b"new");
    }

    #[test]
    fn failed_file_sync_or_rename_preserves_the_last_confirmed_record() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("record");
        write_atomic(&file, b"old").unwrap();
        for step in ["file", "rename"] {
            fail(step, &file);
            assert!(write_atomic(&file, b"new").is_err());
            assert_eq!(fs::read(&file).unwrap(), b"old");
        }
        write_atomic(&file, b"new").unwrap();
        assert_eq!(fs::read(file).unwrap(), b"new");
    }

    #[test]
    fn a_reused_picture_must_survive_the_loss_of_unflushed_names() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().canonicalize().unwrap();
        let picture = folder.join("saved.png");
        fs::write(&picture, b"abc").unwrap();
        fail("directory", &folder);
        assert!(!seal_matching_file(&picture, b"abcd").unwrap());
        assert!(seal_matching_file(&picture, b"abc").is_err());
        assert!(seal_matching_file(&picture, b"abc").unwrap());
    }

    #[test]
    fn retry_of_failed_publication_seals_the_visible_record() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let file = root.join("record");
        write_atomic(&file, b"old").unwrap();
        fail("directory", &root);
        assert!(write_atomic(&file, b"new").is_err());
        assert_eq!(fs::read(&file).unwrap(), b"new");
        fail("directory", &root);
        assert!(seal_file(&file).is_err());
        seal_file(&file).unwrap();
        assert_eq!(fs::read(file).unwrap(), b"new");
    }

    #[test]
    fn failed_journal_append_does_not_advance_the_acknowledged_prefix() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let file = root.join("any/log.jsonl");
        let mut offset = 0;
        append_journal_line(&file, &mut offset, b"first\n").unwrap();
        fail("directory", &root.join("any"));
        assert!(append_journal_line(&file, &mut offset, b"second\n").is_err());
        assert_eq!(offset, 6);
        append_journal_line(&file, &mut offset, b"second\n").unwrap();
        assert_eq!(fs::read(file).unwrap(), b"first\nsecond\n");
        assert_eq!(offset, 13);
        assert_eq!(complete_journal_prefix(b"first\nsec"), b"first\n");
        let tail = root.join("any/tail.jsonl");
        write_atomic(&tail, b"first\npartial").unwrap();
        append_journal_record(&tail, b"second\n").unwrap();
        assert_eq!(fs::read(tail).unwrap(), b"first\nsecond\n");
    }

    #[test]
    fn retry_of_failed_removal_must_seal_the_missing_entry() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let file = root.join("record");
        write_atomic(&file, b"old").unwrap();
        fail("directory", &root);
        assert!(remove_file_synced(&file).is_err());
        assert!(!file.exists());
        fail("directory", &root);
        assert!(remove_file_synced(&file).is_err());
        remove_file_synced(&file).unwrap();
        assert!(!file.exists());
    }
}
