//! An item's attachments, in a folder of their own. A file is known by its digest: only what matches
//! the item's entry is ever read as that file, whatever it's called on this disk. (Two computers
//! can each have attached one of the same name before their queues met.)
use super::store::{self, Item, Store, file_name};
use kuvo_store::files;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{File, Metadata, OpenOptions},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
};

pub(super) mod staging;

pub(super) struct Download {
    pub media_type: String,
    pub bytes: Vec<u8>,
}

pub(super) enum ReadError {
    Missing,
    TooLarge(u64),
}

/// Read the named regular file only while its directory is still the one the queue owns.
pub(super) fn read(store: &Store, item: &Item, name: &str, limit: u64) -> Result<Download, ReadError> {
    let kept = entry(item, name).ok_or(ReadError::Missing)?;
    let media_type = kept["type"].as_str().ok_or(ReadError::Missing)?.to_owned();
    let (_, bytes) = find(store, &item.id, kept, limit)?;
    Ok(Download { media_type, bytes })
}

/// What an item says of its attachment `name`.
pub(super) fn entry<'a>(item: &'a Item, name: &str) -> Option<&'a Value> {
    item.files.iter().find(|entry| entry["name"].as_str() == Some(name))
}

/// Whether `bytes` are the file of `entry`. (One attached before 0.8.0 has its size alone.)
pub(super) fn is_file(entry: &Value, bytes: &[u8]) -> bool {
    entry["size"].as_f64() == Some(bytes.len() as f64)
        && entry["sha256"].as_str().is_none_or(|digest| digest == kuvo_wire::keys::encode(&Sha256::digest(bytes)))
}

/// The file of `entry` and what it's called here: what the item calls it, or where that's another
/// file, the one with its digest.
fn find(store: &Store, item: &str, entry: &Value, limit: u64) -> Result<(String, Vec<u8>), ReadError> {
    let name = entry["name"].as_str().ok_or(ReadError::Missing)?;
    let named = |name: &str| match bytes_of(store, item, name, limit) {
        Ok(bytes) => is_file(entry, &bytes).then_some(Ok(bytes)),
        // (One too large to look into goes by its size.)
        Err(ReadError::TooLarge(size)) => (entry["size"].as_f64() == Some(size as f64)).then_some(Err(ReadError::TooLarge(size))),
        Err(ReadError::Missing) => None,
    };
    // (`named`: one without a digest that two copies' meeting gave another name.)
    for name in entry["named"].as_str().into_iter().chain([name]) {
        if let Some(found) = named(name) {
            return found.map(|bytes| (name.to_owned(), bytes));
        }
    }
    if entry["sha256"].is_string()
        && store::item_id(item)
        && let Ok(Some(root)) = move_files_root(store, false)
        && let Ok(others) = std::fs::read_dir(root.join(item))
    {
        for other in others.flatten() {
            let Ok(other_name) = other.file_name().into_string() else { continue };
            if other_name != name
                && other.metadata().is_ok_and(|info| entry["size"].as_f64() == Some(info.len() as f64))
                && let Some(found) = named(&other_name)
            {
                return found.map(|bytes| (other_name, bytes));
            }
        }
    }
    Err(ReadError::Missing)
}

/// What the file of `entry` is called on this computer, if it's here.
pub(super) fn called(store: &Store, item: &str, entry: &Value) -> Option<String> {
    find(store, item, entry, staging::MOST_FILE).ok().map(|(name, _)| name)
}

/// The same file, whole.
pub(super) fn bytes(store: &Store, item: &str, entry: &Value) -> Option<Vec<u8>> {
    find(store, item, entry, staging::MOST_FILE).ok().map(|(_, bytes)| bytes)
}

/// Whether a file of its name and size is here, without a look into it.
pub(super) fn stands(store: &Store, item: &str, entry: &Value) -> bool {
    [&entry["named"], &entry["name"]].into_iter().filter_map(Value::as_str)
        .filter_map(|name| open_saved(store, item, name)?.metadata().ok())
        .any(|file| entry["size"].as_f64() == Some(file.len() as f64))
}

/// At most `most` bytes from `from` of the file called `name` here, while it has this size.
pub(super) fn part(store: &Store, item: &str, name: &str, size: u64, from: u64, most: usize) -> Option<Vec<u8>> {
    let mut file = open_saved(store, item, name)?;
    if file.metadata().ok()?.len() != size {
        return None;
    }
    file.seek(io::SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.take(most as u64).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Keeps a file another computer had. Where its name is another file's here, it's called by its
/// digest too.
pub(super) fn keep(store: &Store, item: &str, entry: &Value, bytes: &[u8]) -> io::Result<()> {
    let Some(name) = entry["name"].as_str() else { return Ok(()) };
    add_file(store, item, name, bytes).or_else(|error| match entry["sha256"].as_str() {
        Some(digest) => add_file(store, item, digest, bytes),
        None => Err(error),
    })
}

fn bytes_of(store: &Store, item: &str, name: &str, limit: u64) -> Result<Vec<u8>, ReadError> {
    use ReadError::{Missing, TooLarge};
    let file = open_saved(store, item, name).ok_or(Missing)?;
    let size = file.metadata().map_err(|_| Missing)?.len();
    if size > limit {
        return Err(TooLarge(size));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size + 1).read_to_end(&mut bytes).map_err(|_| Missing)?;
    if bytes.len() as u64 != size {
        return Err(Missing);
    }
    Ok(bytes)
}

pub(super) fn open_saved(store: &Store, item: &str, name: &str) -> Option<File> {
    if !store::item_id(item) || !file_name(name) {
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
    if !store::item_id(item) || !file_name(name) {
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

/// Takes away the files of the entries an item no longer has, and none that it still `kept`.
pub(super) fn remove(store: &Store, id: &str, removed: &[Value], kept: &[Value]) -> io::Result<()> {
    if removed.is_empty() {
        return Ok(());
    }
    let kept: HashSet<_> = kept.iter().filter_map(|entry| called(store, id, entry)).collect();
    let names: Vec<_> = removed.iter().filter_map(|entry| called(store, id, entry)).filter(|name| !kept.contains(name)).collect();
    let run = store
        .root
        .parent()
        .expect("Work Queue under run")
        .canonicalize()?;
    let queue = run.join("work-queue");
    let files_dir = queue.join("files");
    let item = files_dir.join(id);
    let paths = [run, queue, files_dir, item.clone()];
    if store::item_id(id) && folders(&paths).is_some() {
        for name in names.iter().filter(|name| file_name(name)) {
            let path = item.join(name);
            if path.parent() == Some(item.as_path()) {
                files::remove_file_synced(&path)?;
            }
        }
    }
    Ok(())
}

/// Takes away the attachments of items deleted for good, wherever that was: on this computer, or on
/// another that the queue came from or went to. Their receipts say so, so what a power cut left goes
/// the next time.
pub(super) fn forget_deleted(store: &Store, setup: Option<&str>) -> Result<(), store::Error> {
    if !store.root.join("files").exists() {
        return Ok(());
    }
    let Some(root) = move_files_root(store, false)? else { return Ok(()) };
    let mut listed = None;
    for folder in std::fs::read_dir(&root)? {
        let folder = folder?;
        let Ok(id) = folder.file_name().into_string() else { continue };
        if !store::item_id(&id) || !super::items::has_deleted_receipt(store, setup, &id)? {
            continue;
        }
        // (An item that's still here in any way keeps its files.)
        let listed = match &mut listed {
            Some(listed) => listed,
            none => none.insert(store.view()?.listed()),
        };
        if listed.contains(&id) {
            continue;
        }
        if folder.file_type()?.is_dir() {
            files::remove_tree_synced(&folder.path())?;
        } else {
            files::remove_file_synced(&folder.path())?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::copies::files::Row;
    use kuvo_store::work_queue::Fence;
    use serde_json::json;

    const ID: &str = "wqi_00000000000000000001";

    fn queue() -> (tempfile::TempDir, Store) {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        std::fs::create_dir_all(&store.root).unwrap();
        (home, store)
    }

    fn file(name: &str, bytes: &[u8]) -> Value {
        json!({"name":name,"size":bytes.len(),"sha256":kuvo_wire::keys::encode(&Sha256::digest(bytes)),"type":"text/plain"})
    }

    fn item(files: Value) -> Item {
        Item::read("usr_you", &json!({"id":ID,"title":"Sow","status":"todo","number":1,"order":1,
            "created":{"at":1,"by":{"user":true}},"updated":{"at":1,"by":{"user":true}},"files":files})).unwrap()
    }

    fn text(store: &Store, item: &Item, name: &str) -> Option<String> {
        read(store, item, name, staging::MOST_FILE).ok().map(|file| String::from_utf8(file.bytes).unwrap())
    }

    /// Two computers each attached another spec.txt of the same size, and the item has both now.
    #[test]
    fn a_file_is_read_by_what_it_is_not_by_its_name() {
        let (_home, store) = queue();
        let (ours, theirs) = (file("spec 2.txt", b"ours"), file("spec.txt", b"them"));
        let both = item(json!([theirs, ours]));
        add_file(&store, ID, "spec.txt", b"ours").unwrap();
        assert_eq!(text(&store, &both, "spec.txt"), None, "this computer's own file opened as the other's");
        assert_eq!(text(&store, &both, "spec 2.txt").as_deref(), Some("ours"));
        // The other arrives, though its name is taken here.
        keep(&store, ID, &theirs, b"them").unwrap();
        assert_eq!(text(&store, &both, "spec.txt").as_deref(), Some("them"));
        assert_eq!(text(&store, &both, "spec 2.txt").as_deref(), Some("ours"));
        // Taking one off the item leaves the other's.
        remove(&store, ID, std::slice::from_ref(&theirs), std::slice::from_ref(&ours)).unwrap();
        assert_eq!(text(&store, &both, "spec.txt"), None);
        assert_eq!(text(&store, &both, "spec 2.txt").as_deref(), Some("ours"));
        // (One from before files had a digest goes by its name and size, also once the item calls it
        // something else.)
        assert_eq!(text(&store, &item(json!([{"name":"spec 3.txt","named":"spec.txt","size":4,"type":"text/plain"}])), "spec 3.txt").as_deref(), Some("ours"));
        assert_eq!(text(&store, &item(json!([{"name":"spec.txt","size":4,"type":"text/plain"}])), "spec.txt").as_deref(), Some("ours"));
    }

    #[test]
    fn only_the_files_of_items_deleted_for_good_go() {
        let (_home, store) = queue();
        let id = |n: u32| format!("wqi_{n:020}");
        for n in 1..=4 { add_file(&store, &id(n), "notes.txt", b"text").unwrap(); }
        // The second is deleted for good, the third in another setup, and the fourth is still in the copy.
        for (n, setup) in [(2, "lab"), (3, "other"), (4, "lab")] {
            store.put_fence(Fence::Deleted, &id(n), json!({"id":id(n),"at":1,"setup":setup})).unwrap();
        }
        let row = Row::new("usr_you", json!({"id":id(4),"title":"Kept","status":"todo","number":4}));
        store.change(|| store.adopt_copy(crate::queue::copies::files::Mark { setup: "lab".into(), ..Default::default() }, vec![row], vec![], false)).unwrap();
        forget_deleted(&store, Some("lab")).unwrap();
        let left: Vec<_> = (1..=4).filter(|n| open_saved(&store, &id(*n), "notes.txt").is_some()).collect();
        assert_eq!(left, [1, 3, 4]);
    }
}
