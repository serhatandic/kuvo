//! One-time rollback copy for the TypeScript beta switch. The updater owns
//! stopping writers before calling this hook and must wait for it to succeed.
#[cfg(not(target_os = "macos"))]
use std::io;
use std::{
    fs,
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

impl Backups {
    /// Copy the quiesced home for manual rollback, including beta archives and
    /// configuration. A published copy is kept intact on every retry.
    pub fn preserve_before_rust(&self) -> Result<PathBuf> {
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
        if let Some(meta) = stat(&saved)? {
            return if meta.is_dir() {
                files::sync_folder_through(&backups, &home)?;
                Ok(saved)
            } else {
                Err(Error::Message("The pre-switch copy path is occupied."))
            };
        }
        for entry in fs::read_dir(&backups)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(STAGE) && entry.file_type()?.is_dir()
            {
                files::remove_tree_synced(&entry.path())?;
            }
        }
        let stage = tempfile::Builder::new()
            .prefix(STAGE)
            .tempdir_in(&backups)?;
        let draft = stage.path().join(COPY);
        copy_directory(&home, &draft, Some(&backups))?;
        files::sync_tree(&draft, &home)?;
        files::replace_synced(&draft, &saved)?;
        files::sync_folder_through(&backups, &home)?;
        Ok(saved)
    }
}

fn copy_directory(from: &Path, to: &Path, backups: Option<&Path>) -> Result<()> {
    files::private_folder(to)?;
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
            copy_directory(&source, &target, backups)?;
        } else {
            copy_entry(&source, &target)?;
        }
    }
    fs::set_permissions(to, fs::symlink_metadata(from)?.permissions())?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn copy_entry(from: &Path, to: &Path) -> Result<()> {
    files::clone_mac_entry(from, to, true)?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn copy_entry(from: &Path, to: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(from)?;
    // Sockets name live IPC endpoints and carry no files to restore.
    if kuvo_os::files::is_socket(&meta) {
        return Ok(());
    }
    if meta.is_symlink() {
        kuvo_os::files::copy_link(from, to, &meta)?;
    } else if meta.is_dir() {
        copy_directory(from, to, None)?;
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
