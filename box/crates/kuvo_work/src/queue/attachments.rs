use super::store::{Item, Store, file_name};
use kuvo_store::files;
use std::{
    fs::{File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};

pub(super) mod staging;

pub(super) struct Download {
    pub media_type: String,
    pub bytes: Vec<u8>,
}

/// Read the named regular file only while its directory is still the one the queue owns.
pub(super) fn read(store: &Store, item: &Item, name: &str) -> Option<Download> {
    let kept = item
        .files
        .iter()
        .find(|entry| entry["name"].as_str() == Some(name))?;
    let media_type = kept["type"].as_str()?.to_owned();
    let mut file = open_saved(store, &item.id, name)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(Download { media_type, bytes })
}

pub(super) fn open_saved(store: &Store, item: &str, name: &str) -> Option<File> {
    if !super::store::item_id(item) || !file_name(name) {
        return None;
    }
    let run = store.root.parent()?.canonicalize().ok()?;
    let queue = run.join("work-queue");
    let files = queue.join("files");
    let folder = files.join(item);
    let parents = [run, queue, files, folder.clone()];
    let before = folders(&parents)?;
    let path = folder.join(name);
    if path.parent() != Some(folder.as_path()) {
        return None;
    }
    let file = open(&path, false).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || is_link(&metadata) {
        return None;
    }
    let opened = files::opened_file_stamp(&file).ok()?;
    let saved = open(&path, false).ok()?;
    let saved_metadata = saved.metadata().ok()?;
    if !saved_metadata.is_file()
        || is_link(&saved_metadata)
        || files::opened_file_stamp(&saved).ok()? != opened
        || folders(&parents)? != before
    {
        return None;
    }
    Some(file)
}

/// An attachment that came from another computer, beside its item's other files; one already
/// there by that name is kept.
pub(super) fn add_file(store: &Store, item: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
    if !super::store::item_id(item) || !file_name(name) {
        return Ok(());
    }
    let parent = move_files_root(store, true)?.expect("created attachment root");
    let folder = parent.join(item);
    files::create_private_dirs(&folder)?;
    let metadata = open(&folder, true)?.metadata()?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(io::Error::other("Invalid Work Queue attachment directory."));
    }
    let destination = folder.join(name);
    match files::write_new(&destination, bytes) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let mut saved = open_saved(store, item, name)
                .ok_or_else(|| io::Error::other("Invalid saved attachment."))?;
            let mut current = Vec::new();
            saved.read_to_end(&mut current)?;
            if current != bytes {
                return Err(io::Error::other("A live file already uses that attachment name."));
            }
            files::seal_file(&destination)
        }
        Err(error) => Err(error),
    }
}

pub(super) fn remove(store: &Store, id: &str, names: &[String]) -> io::Result<()> {
    if names.is_empty() {
        return Ok(());
    }
    let run = store
        .root
        .parent()
        .expect("Work Queue under run")
        .canonicalize()?;
    let queue = run.join("work-queue");
    let files_dir = queue.join("files");
    let item = files_dir.join(id);
    let paths = [run, queue, files_dir, item.clone()];
    if super::store::item_id(id) && folders(&paths).is_some() {
        for name in names.iter().filter(|name| file_name(name)) {
            let path = item.join(name);
            if path.parent() == Some(item.as_path()) {
                files::remove_file_synced(&path)?;
            }
        }
    }
    Ok(())
}

pub(super) fn move_files_root(store: &Store, create: bool) -> io::Result<Option<PathBuf>> {
    let run = store
        .root
        .parent()
        .expect("Work Queue under run")
        .canonicalize()?;
    let queue = run.join("work-queue");
    let parent = queue.join("files");
    let queue_info = open(&queue, true)?.metadata()?;
    if !queue_info.is_dir() || is_link(&queue_info) {
        return Err(io::Error::other("Invalid Work Queue attachment directory."));
    }
    if create {
        files::create_private_dirs(&parent)?;
    }
    let folder = match open(&parent, true) {
        Err(error) if !create && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let info = folder.metadata()?;
    if !info.is_dir() || is_link(&info) {
        return Err(io::Error::other("Invalid Work Queue attachment directory."));
    }
    Ok(Some(parent))
}

type FolderIdentity = (u64, u128, Option<i128>);

fn folders(paths: &[PathBuf; 4]) -> Option<Vec<FolderIdentity>> {
    paths
        .iter()
        .map(|path| {
            let folder = open(path, true).ok()?;
            let info = folder.metadata().ok()?;
            if !info.is_dir() || is_link(&info) {
                return None;
            }
            // A sibling write can change the directory's revision without replacing it.
            // Verify its identity; the opened attachment still uses its complete stamp.
            let stamp = files::opened_file_stamp(&folder).ok()?;
            Some((stamp.device, stamp.file, stamp.created_ns))
        })
        .collect()
}

#[cfg(unix)]
fn is_link(metadata: &Metadata) -> bool {
    metadata.is_symlink()
}

#[cfg(windows)]
fn is_link(metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes()
        & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
        != 0
}

#[cfg(unix)]
fn open(path: &Path, directory: bool) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let flags = libc::O_NONBLOCK | libc::O_NOFOLLOW;
    let flags = if directory {
        flags | libc::O_DIRECTORY
    } else {
        flags
    };
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

#[cfg(windows)]
fn open(path: &Path, directory: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };
    let mut options = OpenOptions::new();
    if directory {
        options
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    } else {
        options
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

/// Keep recovered attachment names and metadata; a retry may reuse identical bytes,
/// but must never replace another saved file.
pub(super) fn restore_files(
    source: &Store,
    target: &Store,
    item: &Item,
) -> io::Result<Vec<serde_json::Value>> {
    let mut kept = Vec::new();
    for attachment in &item.files {
        let name = attachment["name"].as_str().filter(|name| file_name(name))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid restored attachment name."))?;
        let mut saved = open_saved(source, &item.id, name)
            .ok_or_else(|| io::Error::other(format!("Restored attachment {name} couldn't be read.")))?;
        let mut bytes = Vec::new();
        saved.read_to_end(&mut bytes)?;
        let parent = move_files_root(target, true)?.expect("created attachment root");
        let folder = parent.join(&item.id);
        files::create_private_dirs(&folder)?;
        let metadata = open(&folder, true)?.metadata()?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(io::Error::other("Invalid Work Queue attachment directory."));
        }
        let destination = folder.join(name);
        match files::write_new(&destination, &bytes) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                let equal = open_saved(target, &item.id, name)
                    .and_then(|mut file| {
                        let mut current = Vec::new();
                        file.read_to_end(&mut current).ok()?;
                        Some(current == bytes)
                    })
                    .unwrap_or(false);
                if !equal {
                    return Err(io::Error::other(
                        "A live file already uses that attachment name.",
                    ));
                }
                files::seal_file(&destination)?;
            }
            Err(error) => return Err(error),
        }
        kept.push(attachment.clone());
    }
    Ok(kept)
}
