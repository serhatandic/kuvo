//! One-time rollback copy for the TypeScript beta switch. The updater owns
//! stopping writers before calling this hook and must wait for it to succeed.
//!
//! Outside a Mac (which clones) the copy is a byte copy, so most of it is made
//! while the beta still runs (`prepare_before_rust`). With the beta stopped,
//! only what changed since that copy began is copied again: an entry whose
//! inode change time is older than the copy's start, with the same size and
//! modification time, is the bytes the prepared copy holds.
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
/// Whether a copy is made while the beta runs: a Mac clones once it stops, and
/// Windows (which never ran the beta) keeps no change time to go by.
const PREPARES: bool = cfg!(all(unix, not(target_os = "macos")));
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
    /// what it copied for the next. Nothing to do on a Mac, which clones.
    pub fn prepare_before_rust(&self) -> Result<()> {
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
        if since.is_none() && stat(&stage)?.is_some() {
            files::remove_tree_synced(&stage)?;
        }
        files::private_folder(&stage)?;
        // Taken before reading: whatever changes from now on is copied again.
        let starting = stage.join(STARTING);
        remove_if_there(&starting)?;
        fs::File::create_new(&starting)?;
        remove_if_there(&stage.join(DONE))?;
        copy_directory(&place.home, &stage.join(COPY), since, Some(&place.backups))?;
        files::sync_large_tree(&stage, &place.home)?;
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
        copy_directory(&place.home, &draft, since, Some(&place.backups))?;
        files::sync_large_tree(&draft, &place.home)?;
        files::replace_synced(&draft, &place.saved)?;
        if since.is_some() {
            files::remove_tree_synced(&prepared)?;
        }
        files::sync_folder_through(&place.backups, &place.home)?;
        Ok(place.saved)
    }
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

/// `to` made `from`'s copy: whole, or from an earlier copy of it begun at `since`.
fn copy_directory(from: &Path, to: &Path, since: Option<i128>, backups: Option<&Path>) -> Result<()> {
    files::private_folder(to)?;
    let mut names = HashSet::new();
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let source = entry.path();
        let target = to.join(&name);
        if backups == Some(from) {
            let leaf = name.to_string_lossy();
            if leaf == COPY || leaf.starts_with(STAGE) || leaf.starts_with(LOCK) {
                continue;
            }
        }
        if backups == Some(source.as_path()) {
            copy_directory(&source, &target, since, backups)?;
        } else {
            copy_entry(&source, &target, since)?;
        }
        names.insert(name);
    }
    if since.is_some() {
        remove_others(to, &names)?;
    }
    fs::set_permissions(to, fs::symlink_metadata(from)?.permissions())?;
    Ok(())
}

/// What an earlier copy has that the home no longer does.
fn remove_others(folder: &Path, kept: &HashSet<OsString>) -> Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !kept.contains(&entry.file_name()) {
            kuvo_os::files::remove_tree(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn copy_entry(from: &Path, to: &Path, _since: Option<i128>) -> Result<()> {
    files::clone_mac_entry(from, to, true)?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn copy_entry(from: &Path, to: &Path, since: Option<i128>) -> Result<()> {
    let meta = fs::symlink_metadata(from)?;
    let earlier = stat(to)?;
    // Sockets name live IPC endpoints and carry no files to restore.
    if kuvo_os::files::is_socket(&meta) {
        if earlier.is_some() {
            kuvo_os::files::remove_tree(to)?;
        }
        return Ok(());
    }
    if meta.is_dir() {
        if earlier.as_ref().is_some_and(|earlier| !earlier.is_dir()) {
            kuvo_os::files::remove_tree(to)?;
        }
        return copy_directory(from, to, since, None);
    }
    if let Some(earlier) = earlier {
        let same = if meta.is_symlink() {
            earlier.is_symlink() && fs::read_link(from)? == fs::read_link(to)?
        } else {
            earlier.is_file() && unchanged(&meta, &earlier, since)
        };
        if same {
            return Ok(());
        }
        // (Flushed with the rest of the copy.)
        kuvo_os::files::remove_tree(to)?;
    }
    if meta.is_symlink() {
        kuvo_os::files::copy_link(from, to, &meta)?;
    } else if meta.is_file() {
        let mut source = super::archive::regular(from)?;
        let mut target = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(to)?;
        io::copy(&mut source, &mut target)?;
        target.set_permissions(meta.permissions())?;
        target.set_times(fs::FileTimes::new().set_modified(meta.modified()?))?;
    } else {
        return Err(Error::Detail(format!(
            "Cannot preserve the filesystem entry {}.",
            from.display()
        )));
    }
    Ok(())
}

/// Whether the earlier copy of a file still holds its bytes: the file last
/// changed before that copy began, and the copy was finished (its size and
/// modification time are set last).
#[cfg(not(target_os = "macos"))]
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
