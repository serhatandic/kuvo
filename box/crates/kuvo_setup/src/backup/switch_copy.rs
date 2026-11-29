//! One-time rollback copy for the TypeScript beta switch. The updater owns
//! stopping writers before calling this hook and must wait for it to succeed.
//!
//! Most of the copy is made while the beta still runs (`prepare_before_rust`): a Mac clones it
//! (a folder at a time), elsewhere it's a byte copy. With the beta stopped, only what changed
//! since that copy began is copied again: an entry whose inode change time is older than the
//! copy's start, with the same size and modification time, is the bytes the prepared copy
//! holds. Kuvo's temporary files and caches stay out of it.
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_store::{
    files,
    home::Home,
    layout::{self, Layout},
    locks::OwnedLock,
};

use super::{Backups, Error, Result, inventory::stat};
use crate::{actor::validate_disk, storage::Files};

const COPY: &str = "before-rust";
const STAGE: &str = ".before-rust-stage-";
const LOCK: &str = ".before-rust.lock";
/// Whether a copy is made while the beta runs: Windows (which never ran the beta) keeps no
/// change time to go by.
const PREPARES: bool = cfg!(unix);
/// The home's folders the copy leaves out: what Kuvo starts keeps its temporary files
/// (`TMPDIR`) and caches (`XDG_CACHE_HOME`) there, nothing a rollback needs.
const LEFT_OUT: [&str; 2] = ["tmp", "cache"];
/// The copy made while the beta runs, kept across tries until it's published.
const PREPARED: &str = ".before-rust-stage-prepared";
/// In the prepared stage: made as its copy began (its change time is when),
/// and the one for the round under way.
const STARTED: &str = "started";
const STARTING: &str = "starting";
/// In the prepared stage: its copy is whole and on the disk.
const DONE: &str = "done";

/// Whether the Rust resident can open this beta home as it lies: its layout
/// is committed at the frozen version and its setup, if any, is checkpointed.
/// The switch asks before stopping anything, and again once writers stopped.
pub fn ready_for_rust(home: &Home) -> Result<()> {
    if layout::inspect(home)? != Layout::Current {
        return Err(Error::Message(NOT_READY));
    }
    validate_disk(&Files::new(home.root().to_owned())).map_err(|_| Error::Message(NOT_READY))
}

const NOT_READY: &str =
    "Kuvo is finishing an earlier change on this computer. The update tries again on its own.";

/// The pre-switch folder, locked, and the published copy if there is one.
struct Place {
    home: PathBuf,
    backups: PathBuf,
    saved: PathBuf,
    _guard: OwnedLock,
}

impl Backups {
    fn before_rust(&self) -> Result<Place> {
        let home = self.root().canonicalize()?;
        ready_for_rust(&Home::new(home.clone())?)?;
        let backups = home.join("backups");
        if stat(&backups)?.is_some_and(|meta| !meta.is_dir()) {
            return Err(Error::Message(
                "The pre-switch backup folder contains a link.",
            ));
        }
        files::private_folder(&backups)?;
        let _guard = OwnedLock::acquire(&backups.join(LOCK), Duration::from_millis(100))?;
        let saved = backups.join(COPY);
        if stat(&saved)?.is_some_and(|meta| !meta.is_dir()) {
            return Err(Error::Message("The pre-switch copy path is occupied."));
        }
        Ok(Place {
            home,
            backups,
            saved,
            _guard,
        })
    }

    /// Copy the home while the beta still runs, so the copy with writers
    /// stopped has only their latest changes to take. A try cut short keeps
    /// what it copied for the next. A disk without room for the copy is said
    /// before anything is copied or stopped.
    pub fn prepare_before_rust(&self) -> Result<()> {
        self.prepare_before_rust_within(None)
    }

    /// `prepare_before_rust` with the disk's free bytes as given (a test's), or as they are.
    #[doc(hidden)]
    pub fn prepare_before_rust_within(&self, free: Option<u64>) -> Result<()> {
        if !PREPARES {
            return Ok(());
        }
        let place = self.before_rust()?;
        if stat(&place.saved)?.is_some() {
            return Ok(());
        }
        remove_stages(&place.backups, true)?;
        let stage = place.backups.join(PREPARED);
        let since = prepared_since(&stage)?;
        if since.is_none() {
            if stat(&stage)?.is_some() {
                files::remove_tree_synced(&stage)?;
            }
            let free = match free {
                Some(free) => free,
                None => kuvo_os::files::disk_space(&place.backups)?.available,
            };
            room_for_copy(&place, free)?;
        }
        files::private_folder(&stage)?;
        // Taken before reading: whatever changes from now on is copied again.
        let starting = stage.join(STARTING);
        remove_if_there(&starting)?;
        fs::File::create_new(&starting)?;
        remove_if_there(&stage.join(DONE))?;
        let mut copy = Copy::new(&place, since);
        let draft = stage.join(COPY);
        copy.folder(&place.home, &draft)?;
        copy.flush(&draft, &place.home)?;
        files::replace_synced(&starting, &stage.join(STARTED))?;
        fs::File::create_new(stage.join(DONE))?;
        files::sync_folder_through(&stage, &place.home)?;
        Ok(())
    }

    /// Copy the quiesced home for manual rollback, including beta archives and
    /// configuration. A published copy is kept intact on every retry.
    pub fn preserve_before_rust(&self) -> Result<PathBuf> {
        let place = self.before_rust()?;
        if stat(&place.saved)?.is_some() {
            remove_stages(&place.backups, false)?;
            files::sync_folder_through(&place.backups, &place.home)?;
            return Ok(place.saved);
        }
        let prepared = place.backups.join(PREPARED);
        let since = prepared_since(&prepared)?;
        remove_stages(&place.backups, since.is_some())?;
        let fresh;
        let stage = if since.is_some() {
            prepared.as_path()
        } else {
            fresh = tempfile::Builder::new()
                .prefix(STAGE)
                .tempdir_in(&place.backups)?;
            fresh.path()
        };
        let draft = stage.join(COPY);
        let mut copy = Copy::new(&place, since);
        copy.folder(&place.home, &draft)?;
        copy.flush(&draft, &place.home)?;
        files::replace_synced(&draft, &place.saved)?;
        if since.is_some() {
            files::remove_tree_synced(&prepared)?;
        }
        files::sync_folder_through(&place.backups, &place.home)?;
        Ok(place.saved)
    }
}

/// Room on the disk for the whole copy: its bytes where it's a byte copy, the entries' own
/// records where it's a clone, and room to spare for what the switch writes meanwhile.
fn room_for_copy(place: &Place, free: u64) -> Result<()> {
    const GB: u64 = 1 << 30;
    let need = copy_size(&place.home, place)?;
    let need = need.saturating_add((need / 20).max(GB));
    if free >= need {
        return Ok(());
    }
    let gb = |bytes: u64| bytes.div_ceil(GB);
    Err(Error::Detail(format!(
        "There isn’t room on this computer to update Kuvo: it needs about {} GB free, and {} GB is. \
         Free some space (empty the Trash, or remove large files you don’t need), and the update carries on by itself.",
        gb(need),
        free / GB,
    )))
}

/// What copying a folder takes on this disk: at the home, but what's left out and the switch
/// copy's own folders.
fn copy_size(folder: &Path, place: &Place) -> Result<u64> {
    /// What an entry's own record costs the disk: a clone shares the rest (measured at under
    /// 100 bytes on APFS), a byte copy's folder takes a block.
    const RECORD: u64 = if cfg!(target_os = "macos") { 512 } else { 4096 };
    let mut size = RECORD;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if (folder == place.home && left_out(&name)) || (folder == place.backups && own(&name)) {
            continue;
        }
        let meta = entry.metadata()?;
        size += if meta.is_dir() {
            copy_size(&entry.path(), place)?
        } else if meta.is_file() && !cfg!(target_os = "macos") {
            allocated(&meta)
        } else {
            RECORD
        };
    }
    Ok(size)
}

/// A name at the home's top the copy leaves out.
fn left_out(name: &std::ffi::OsStr) -> bool {
    LEFT_OUT.iter().any(|left| name == *left)
}

/// A name in the backups folder that's the switch copy's own: its copy, stages and lock.
fn own(name: &std::ffi::OsStr) -> bool {
    let leaf = name.to_string_lossy();
    leaf == COPY || leaf.starts_with(STAGE) || leaf.starts_with(LOCK)
}

#[cfg(unix)]
fn allocated(meta: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.blocks().saturating_mul(512)
}

#[cfg(not(unix))]
fn allocated(meta: &Metadata) -> u64 {
    meta.len()
}

/// Stages a try cut short left, but the prepared copy when it's `kept`.
fn remove_stages(backups: &Path, kept: bool) -> Result<()> {
    for entry in fs::read_dir(backups)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(STAGE)
            && entry.file_type()?.is_dir()
            && !(kept && name == PREPARED)
        {
            files::remove_tree_synced(&entry.path())?;
        }
    }
    Ok(())
}

/// When the whole prepared copy began, if there is one.
fn prepared_since(stage: &Path) -> Result<Option<i128>> {
    if stat(&stage.join(DONE))?.is_none() {
        return Ok(None);
    }
    Ok(stat(&stage.join(STARTED))?.and_then(|meta| changed(&meta)))
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// One round of the copy: the whole home, or what changed in it `since` an earlier round began.
struct Copy<'a> {
    home: &'a Path,
    backups: &'a Path,
    since: Option<i128>,
    /// What a later round wrote (each path, and whether it's a folder): all it has to flush.
    written: Vec<(PathBuf, bool)>,
}

impl<'a> Copy<'a> {
    fn new(place: &'a Place, since: Option<i128>) -> Self {
        Self {
            home: &place.home,
            backups: &place.backups,
            since,
            written: Vec::new(),
        }
    }

    /// `to` made `from`'s copy: whole, or from an earlier copy of it.
    fn folder(&mut self, from: &Path, to: &Path) -> Result<()> {
        if stat(to)?.is_none() {
            self.wrote(to, true);
        }
        files::private_folder(to)?;
        let mut names = HashSet::new();
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let name = entry.file_name();
            let source = entry.path();
            let target = to.join(&name);
            if (from == self.home && left_out(&name)) || (from == self.backups && own(&name)) {
                continue;
            }
            if source == self.backups {
                self.folder(&source, &target)?;
            } else {
                self.entry(&source, &target)?;
            }
            names.insert(name);
        }
        if self.since.is_some() {
            self.remove_others(to, &names)?;
        }
        fs::set_permissions(to, fs::symlink_metadata(from)?.permissions())?;
        Ok(())
    }

    /// What an earlier copy has that the home no longer does.
    fn remove_others(&mut self, folder: &Path, kept: &HashSet<OsString>) -> Result<()> {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if !kept.contains(&entry.file_name()) {
                self.remove(&entry.path())?;
            }
        }
        Ok(())
    }

    fn entry(&mut self, from: &Path, to: &Path) -> Result<()> {
        let meta = fs::symlink_metadata(from)?;
        let earlier = stat(to)?;
        // Sockets name live IPC endpoints and carry no files to restore.
        if kuvo_os::files::is_socket(&meta) {
            if earlier.is_some() {
                self.remove(to)?;
            }
            return Ok(());
        }
        if meta.is_dir() {
            match &earlier {
                Some(earlier) if earlier.is_dir() => return self.folder(from, to),
                Some(_) => self.remove(to)?,
                None => {}
            }
            // A folder the copy hasn't got: at once, where the disk clones.
            if clone(from, to)? {
                self.wrote(to, true);
                return self.cloned(to);
            }
            return self.folder(from, to);
        }
        if let Some(earlier) = earlier {
            let same = if meta.is_symlink() {
                earlier.is_symlink() && fs::read_link(from)? == fs::read_link(to)?
            } else {
                earlier.is_file() && unchanged(&meta, &earlier, self.since)
            };
            if same {
                return Ok(());
            }
            self.remove(to)?;
        }
        if meta.is_symlink() {
            kuvo_os::files::copy_link(from, to, &meta)?;
            self.named(to);
        } else if meta.is_file() {
            if !clone(from, to)? {
                copy_file(from, to, &meta)?;
            }
            self.wrote(to, false);
        } else {
            return Err(Error::Detail(format!(
                "Cannot preserve the filesystem entry {}.",
                from.display()
            )));
        }
        Ok(())
    }

    /// A folder cloned whole: but the sockets it held, as an entry at a time leaves them out.
    fn cloned(&mut self, folder: &Path) -> Result<()> {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if kuvo_os::files::is_socket(&meta) {
                fs::remove_file(&path)?;
            } else if meta.is_dir() {
                self.wrote(&path, true);
                self.cloned(&path)?;
            } else if meta.is_file() {
                self.wrote(&path, false);
            }
        }
        Ok(())
    }

    fn remove(&mut self, path: &Path) -> Result<()> {
        kuvo_os::files::remove_tree(path)?;
        self.named(path);
        Ok(())
    }

    /// Noted for the flush, with the folder its name is in: only a later round's, as the
    /// first round's flush takes the whole copy.
    fn wrote(&mut self, path: &Path, folder: bool) {
        if self.since.is_some() {
            self.written.push((path.to_owned(), folder));
            self.named(path);
        }
    }

    /// The folder `path`'s name is in, noted for the flush.
    fn named(&mut self, path: &Path) {
        if self.since.is_some()
            && let Some(parent) = path.parent()
        {
            self.written.push((parent.to_owned(), true));
        }
    }

    /// The round's copy on the disk: all of it after a first round, only what it wrote after
    /// a later one (the rest was flushed before that one began). Linux flushes its whole disk
    /// at once either way.
    fn flush(&mut self, copy: &Path, home: &Path) -> Result<()> {
        if self.since.is_none() || cfg!(target_os = "linux") {
            files::sync_large_tree(copy, home)?;
            return Ok(());
        }
        self.written.sort();
        self.written.dedup();
        files::sync_entries(&self.written, copy)?;
        files::sync_folder_through(kuvo_os::files::parent(copy)?, home)?;
        Ok(())
    }
}

/// `from` cloned at `to` where the disk can (a Mac's): false where it can't.
#[cfg(target_os = "macos")]
fn clone(from: &Path, to: &Path) -> Result<bool> {
    Ok(kuvo_os::files::clone_entry(from, to)?)
}

#[cfg(not(target_os = "macos"))]
fn clone(_: &Path, _: &Path) -> Result<bool> {
    Ok(false)
}

fn copy_file(from: &Path, to: &Path, meta: &Metadata) -> Result<()> {
    let mut source = super::archive::regular(from)?;
    let mut target = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    io::copy(&mut source, &mut target)?;
    target.set_permissions(meta.permissions())?;
    target.set_times(fs::FileTimes::new().set_modified(meta.modified()?))?;
    Ok(())
}

/// Whether the earlier copy of a file still holds its bytes: the file last
/// changed before that copy began, and the copy was finished (its size and
/// modification time are set last).
fn unchanged(file: &Metadata, copy: &Metadata, since: Option<i128>) -> bool {
    since.zip(changed(file)).is_some_and(|(since, at)| at < since)
        && file.len() == copy.len()
        && file.modified().ok() == copy.modified().ok()
}

/// When an entry last changed in any way, by the system's own clock (a
/// writer can't set it back). Windows' isn't read here: every file is copied.
#[cfg(unix)]
fn changed(meta: &Metadata) -> Option<i128> {
    use std::os::unix::fs::MetadataExt;
    Some(i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()))
}

#[cfg(windows)]
fn changed(_: &Metadata) -> Option<i128> {
    None
}
