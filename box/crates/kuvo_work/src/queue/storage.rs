//! COMPAT(2027-03-11): Per-owner headers and one independently published file per item. The header is
//! the commit point of the legacy conversion: until it is published, the old
//! document (not any staged item files) is authoritative.
//! Goes when supported upgrades, restores and rollbacks no longer need the old records.
use super::{
    memory,
    store::{self, Error, QUEUE},
};
use kuvo_store::{
    files,
    format::{Fields, Object, ObjectFormat},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

const HEADER: ObjectFormat = ObjectFormat {
    family: QUEUE.family,
    current: 2,
};

pub(super) fn owner_files(folder: &Path) -> Result<Vec<PathBuf>, Error> {
    owner_paths(store::queue_files_kept(folder)?)
}

/// The owner headers among a queue folder's files. An item file whose owner has
/// no header belongs to no queue (the header is the commit point), so it's
/// skipped here rather than refusing the whole Work Queue.
pub(super) fn owner_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, Error> {
    Ok(paths
        .into_iter()
        .filter(|path| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .is_some_and(store::owner_id)
        })
        .collect())
}

/// Item files whose owner has no header.
pub(super) fn ownerless(paths: &[PathBuf]) -> Vec<&PathBuf> {
    let owners: BTreeSet<_> = paths
        .iter()
        .filter_map(|path| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .filter(|owner| store::owner_id(owner))
        })
        .collect();
    paths
        .iter()
        .filter(|path| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.split_once('~'))
                .is_some_and(|(owner, _)| store::owner_id(owner) && !owners.contains(owner))
        })
        .collect()
}

/// Called with the queue writer lock. Before #5562 was fixed, handing away the
/// last item of a queue removed its header and left that item's file behind
/// (the item itself lives on in the queue it was handed to). Such files are
/// moved to `aside/ownerless/` beside the folder, bytes kept, so a later header
/// for that owner can't bring them back as duplicates.
pub(super) fn set_aside_ownerless(folder: &Path) -> Result<(), Error> {
    let paths = store::queue_files_kept(folder)?;
    set_aside(folder, &ownerless(&paths))
}

fn set_aside(folder: &Path, paths: &[&PathBuf]) -> Result<(), Error> {
    if paths.is_empty() {
        return Ok(());
    }
    let aside = folder
        .parent()
        .expect("queue folder parent")
        .join("aside")
        .join("ownerless");
    files::create_private_dirs(&aside)?;
    let moved = paths.iter().try_for_each(|path| -> io::Result<()> {
        // (Never over one set aside before: each one's bytes are kept.)
        let name = path.file_name().expect("queue file name").to_string_lossy();
        let mut target = aside.join(&*name);
        for again in 1.. {
            if !target.try_exists()? {
                break;
            }
            target = aside.join(format!("{name}.{again}"));
        }
        files::replace_synced(path, &target)
    });
    store::wrote_files(paths.iter().map(|path| path.as_path()));
    Ok(moved?)
}

/// Before a header is published for an owner that has none.
fn set_aside_items(folder: &Path, owner: &str) -> Result<(), Error> {
    set_aside(folder, &item_files(folder, owner)?.iter().collect::<Vec<_>>())
}

fn owner_path(folder: &Path, owner: &str) -> PathBuf {
    folder.join(format!("{owner}.json"))
}

pub(super) fn item_name(owner: &str, id: &str) -> OsString {
    // The IDs are case-sensitive, including on case-insensitive filesystems.
    format!("{owner}~{}.json", hex::encode(id)).into()
}

fn item_path(folder: &Path, owner: &str, id: &str) -> PathBuf {
    folder.join(item_name(owner, id))
}

fn item_files(folder: &Path, owner: &str) -> Result<Vec<PathBuf>, Error> {
    memory::items(folder, owner)
}

fn invalid(path: &Path) -> Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("Invalid Work Queue storage at {}", path.display()),
    )
    .into()
}

/// An owner's file: its queue's header, or a legacy document with the rows themselves.
pub(super) struct Header {
    pub record: Object,
    rows: OnceLock<Vec<Arc<Row>>>,
}

impl Header {
    /// A legacy document's rows.
    pub(super) fn rows(&self, on_main: bool) -> &[Arc<Row>] {
        self.rows.get_or_init(|| {
            store::array(self.record.fields.get("items")).iter().cloned().map(|row| Arc::new(Row::new(row, on_main))).collect()
        })
    }

    pub(super) fn highest(&self) -> u64 {
        highest_of(|name| self.record.fields.get(name))
    }
}

fn number(row: &Value) -> u64 {
    row["number"].as_u64().unwrap_or_default()
}

/// The highest number in a queue file as it's saved, whatever else is in it.
pub(super) fn highest_in(file: &Value) -> u64 {
    highest_of(|name| file.get(name))
}

/// Its items' numbers, and the ones an older record keeps for its queue itself (`number`, `top`).
fn highest_of<'a>(field: impl Fn(&str) -> Option<&'a Value>) -> u64 {
    let kept = ["number", "top"].into_iter().filter_map(|name| field(name)?.as_u64());
    store::array(field("items")).iter().map(number).chain(kept).max().unwrap_or_default()
}

/// An owner's header, by the path of its file.
fn header(path: &Path, owner: &str) -> Result<Option<Arc<Header>>, Error> {
    memory::header(path.parent().expect("a queue folder"), owner)
}

pub(super) fn header_on_disk(path: &Path, owner: &str) -> Result<Option<Header>, Error> {
    let bad = || {
        Error::Migration(format!(
            "{owner}'s Work Queue file can't be read, so nothing was changed. Its bytes are kept at {}; restore the file before trying again.",
            path.display()
        ))
    };
    // (A file that can't be opened just now, as one without permission, isn't a damaged one.)
    store::read_one();
    let Some(bytes) = files::read_record(path, |bytes| Ok(bytes.to_vec())).map_err(|error| {
        if error.kind() == io::ErrorKind::InvalidData {
            return bad();
        }
        Error::Migration(format!(
            "{owner}'s Work Queue file can't be read just now, so nothing was changed: try again."
        ))
    })?
    else {
        return Ok(None);
    };
    let record = match serde_json::from_slice(&bytes).map(|value| HEADER.decode(value)) {
        Ok(Ok(record)) => record,
        Ok(Err(error @ kuvo_store::format::Error::Unsupported { .. })) => return Err(error.into()),
        _ => return Err(bad()),
    };
    if record.version == 2 {
        // COMPAT(2027-03-11): Omit the legacy array entirely: older ancillary readers such as
        // the backup exporter must refuse, rather than save an empty owner.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        if record.fields.contains_key("items")
            || record.fields.get("owner").and_then(Value::as_str) != Some(owner)
        {
            return Err(bad());
        }
    } else if !record
        .fields
        .get("items")
        .and_then(Value::as_array)
        .is_some_and(|rows| rows.iter().all(store::valid_item))
    {
        return Err(bad());
    }
    Ok(Some(Header { record, rows: OnceLock::new() }))
}

/// The layout fence and the owner headers are small enough to check before the server
/// answers (older releases refused to boot with an unsupported owner). Item bodies are
/// opened by the background reader, before any Work Queue request can be admitted.
pub(super) fn check_headers(folder: &Path) -> Result<(), Error> {
    for path in owner_paths(store::queue_files_checked(folder)?)? {
        let owner = path.file_stem().unwrap().to_str().unwrap();
        if let Err(error @ Error::Format(kuvo_store::format::Error::Unsupported { .. })) = header_on_disk(&path, owner) {
            return Err(error);
        }
    }
    Ok(())
}

/// An item's row as saved, with the item it reads as, made once for as long as it's kept.
pub(super) struct Row {
    pub value: Value,
    on_main: bool,
    item: OnceLock<Option<Arc<store::Item>>>,
}

impl Row {
    pub(super) fn new(value: Value, on_main: bool) -> Self {
        Self { value, on_main, item: OnceLock::new() }
    }

    pub(super) fn number(&self) -> u64 {
        number(&self.value)
    }

    /// What `store::Item::read` makes of it in `owner`'s queue (always the same owner's).
    pub(super) fn item(&self, owner: &str) -> Option<&Arc<store::Item>> {
        self.item.get_or_init(|| {
            let mut item = store::Item::read(owner, &self.value)?;
            item.on_main = self.on_main;
            Some(Arc::new(item))
        }).as_ref()
    }
}

pub(super) fn read_item_on_disk(path: &Path, owner: &str) -> Result<Value, Error> {
    store::read_one();
    let Some(record) = QUEUE.read(path)? else {
        return Err(invalid(path));
    };
    let items = record
        .fields
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid(path))?;
    if record.fields.get("owner").and_then(Value::as_str) != Some(owner) || items.len() > 1 {
        return Err(invalid(path));
    }
    let Some(item) = items.first() else {
        return Err(invalid(path));
    };
    if !store::valid_item(item)
        || item_path(path.parent().unwrap(), owner, item["id"].as_str().unwrap()) != path
    {
        return Err(invalid(path));
    }
    Ok(item.clone())
}

pub(super) fn read_owner(path: &Path, owner: &str) -> Result<Option<Fields>, Error> {
    // Item files without their owner's header belong to no queue (see owner_paths).
    let Some(header) = header(path, owner)? else {
        return Ok(None);
    };
    let mut fields = header.record.fields.clone();
    if header.record.version == 2 {
        let rows = owner_rows(path, owner)?.unwrap_or_default();
        fields.insert("items".into(), rows.iter().map(|row| row.value.clone()).collect::<Vec<_>>().into());
    }
    Ok(Some(fields))
}

/// An owner's rows as `read_owner` gives them, shared with what's kept in memory rather than
/// copied: none if it has no header.
pub(super) fn owner_rows(path: &Path, owner: &str) -> Result<Option<Vec<Arc<Row>>>, Error> {
    owner_rows_except(path, owner, &BTreeSet::new())
}

/// COMPAT(2027-03-11): `owner_rows` without reading the item files of `skip`: the ones a pending journal is
/// rewriting, which may be half way there (gone, or after a power cut empty). The caller puts
/// those rows in from the journal. A legacy owner file's rows are all given: the caller takes
/// those out itself.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub(super) fn owner_rows_except(path: &Path, owner: &str, skip: &BTreeSet<String>) -> Result<Option<Vec<Arc<Row>>>, Error> {
    memory::rows(path.parent().expect("a queue folder"), owner, skip)
}

/// The files a change of these items of `owner`'s goes by: the owner's own, and each item's.
pub(super) fn files_of<'a>(folder: &Path, owner: &str, ids: impl IntoIterator<Item = &'a str>) -> Vec<PathBuf> {
    std::iter::once(owner_path(folder, owner)).chain(ids.into_iter().map(|id| item_path(folder, owner, id))).collect()
}

/// Before a change is saved, under the writer lock: the owner's file and the files of these items
/// are still the ones it was planned from. Another program's edit of one is never written over:
/// it's refused, and planned again from what's there now.
pub(super) fn check_untouched<'a>(folder: &Path, owner: &str, ids: impl IntoIterator<Item = &'a str>) -> Result<(), Error> {
    check_files(&files_of(folder, owner, ids)).or_else(|error| {
        // (What's there now may say itself why it can't be changed.)
        header(&owner_path(folder, owner), owner)?;
        Err(error)
    })
}

/// `check_untouched` for these files.
pub(super) fn check_files(paths: &[PathBuf]) -> Result<(), Error> {
    if memory::untouched(paths.iter().map(PathBuf::as_path))? { Ok(()) } else { Err(Error::Busy) }
}

/// `check_untouched` for all there is in these folders, once a plan was made from the whole of
/// them (`memory::plan_whole`).
pub(super) fn check_folders(folders: &[PathBuf]) -> Result<(), Error> {
    for folder in folders {
        if !memory::all_untouched(folder)? {
            return Err(Error::Busy);
        }
    }
    Ok(())
}

/// Makes a write that looks once more for outside edits just before it replaces anything
/// (`files::write_atomic_checked`). What `check` refuses is given as it said it.
pub(super) fn checked(
    check: impl FnOnce() -> Result<(), Error>,
    write: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Result<(), Error> {
    let (mut check, mut refused) = (Some(check), None);
    let written = write(&mut || match check.take().map_or(Ok(()), |check| check()) {
        Ok(()) => Ok(()),
        Err(error) => {
            refused = Some(error);
            Err(io::ErrorKind::WouldBlock.into())
        }
    });
    match refused {
        Some(error) => Err(error),
        None => Ok(written?),
    }
}

fn map_rows<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Result<BTreeMap<&'a str, &'a Value>, Error> {
    let mut keyed = BTreeMap::new();
    for row in rows {
        let id = row["id"]
            .as_str()
            .filter(|_| store::valid_item(row))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid Work Queue item"))?;
        if keyed.insert(id, row).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Duplicate Work Queue item in owner file",
            )
            .into());
        }
    }
    Ok(keyed)
}

fn item_file(folder: &Path, owner: &str, item: &Value) -> Result<(PathBuf, Fields), Error> {
    let id = item["id"]
        .as_str()
        .filter(|_| store::valid_item(item))
        .ok_or_else(|| invalid(folder))?;
    Ok((
        item_path(folder, owner, id),
        Fields::from_iter([
            ("owner".into(), owner.into()),
            ("items".into(), json!([item])),
        ]),
    ))
}

pub(super) fn split_owner(folder: &Path, owner: &str) -> Result<bool, Error> {
    Ok(store::owner_id(owner) && header(&owner_path(folder, owner), owner)?.is_some_and(|header| header.record.version == 2))
}

pub(super) fn encoded_item(folder: &Path, owner: &str, item: &Value) -> Result<(PathBuf, Vec<u8>), Error> {
    let (path, fields) = item_file(folder, owner, item)?;
    Ok((path, serde_json::to_vec(&QUEUE.encode(fields)).map_err(io::Error::other)?))
}

/// Replaces one file, unless another program changed one of `ours` by the moment it's replaced
/// (`Error::Busy`, and nothing is).
fn replace_checked(path: &Path, bytes: &[u8], ours: &[PathBuf]) -> Result<(), Error> {
    let mut refused = false;
    let written = checked(
        || {
            kill::reached(path, "drafted");
            check_files(ours).inspect_err(|_| refused = true)
        },
        |check| files::write_atomic_checked(path, bytes, check),
    );
    // (What another program wrote stays found, not taken for ours.)
    if !refused {
        store::wrote_files([path]);
    }
    written
}

/// An owner's file with its rows in it, as before each had one of its own, and what else it says:
/// the highest number an older record gave out isn't given out again. (No rows and no such number:
/// no file.)
fn encoded_owner(folder: &Path, owner: &str, rows: &[Value]) -> Result<(PathBuf, Option<Vec<u8>>), Error> {
    let path = owner_path(folder, owner);
    let mut fields = header(&path, owner)?.map(|header| header.record.fields.clone()).unwrap_or_default();
    fields.insert("owner".into(), owner.into());
    fields.insert("items".into(), rows.into());
    let bytes = if highest_of(|name| fields.get(name)) == 0 && rows.is_empty() { None } else {
        Some(serde_json::to_vec(&QUEUE.encode(fields)).map_err(io::Error::other)?)
    };
    Ok((path, bytes))
}

fn write_item(folder: &Path, owner: &str, item: &Value) -> Result<(), Error> {
    let (path, fields) = item_file(folder, owner, item)?;
    store::write(&path, QUEUE, fields)?;
    Ok(())
}

/// A change of this computer's own items as it's written: each of its files before and after it
/// (none: no file), and those it has replaced or taken out so far.
#[derive(Default)]
pub(super) struct Change {
    files: BTreeMap<PathBuf, (Option<Vec<u8>>, Option<Vec<u8>>)>,
    done: BTreeSet<PathBuf>,
}

impl Change {
    /// What `patches` make of a folder with a file for each item.
    pub(super) fn of_items(folder: &Path, patches: &BTreeMap<String, OwnerPatch>) -> Result<Self, Error> {
        let mut change = Self::default();
        for (owner, patch) in patches {
            // COMPAT(2027-03-11): (An owner not split yet has its rows in its own file, and is split
            // by this change: each item is put back in the file it has by then.)
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            let whole = if split_owner(folder, owner)? { None } else {
                Some(owner_rows(&owner_path(folder, owner), owner)?.unwrap_or_default())
            };
            let before = |id: &str| -> Result<Option<Vec<u8>>, Error> {
                let row = match &whole {
                    Some(rows) => rows.iter().find(|row| row.value["id"] == id).cloned(),
                    None => memory::row(folder, owner, id)?,
                };
                row.map(|row| Ok(encoded_item(folder, owner, &row.value)?.1)).transpose()
            };
            for row in &patch.put {
                let (path, after) = encoded_item(folder, owner, row)?;
                change.files.insert(path, (before(row["id"].as_str().unwrap_or_default())?, Some(after)));
            }
            for id in &patch.remove {
                change.files.insert(item_path(folder, owner, id), (before(id)?, None));
            }
        }
        Ok(change)
    }

    /// What `owners` (each with all its rows) make of a folder with a file for each owner.
    pub(super) fn of_owners(folder: &Path, owners: &BTreeMap<String, Vec<Value>>) -> Result<Self, Error> {
        let mut change = Self::default();
        for (owner, rows) in owners {
            let (path, after) = encoded_owner(folder, owner, rows)?;
            change.files.insert(path.clone(), (files::read(&path)?, after));
        }
        Ok(change)
    }

    /// Takes a refused change back, so it's not made later either: each file it wrote is as it was
    /// before. One another program changed since is that program's, and stays.
    pub(super) fn take_back(&self, folder: &Path) -> Result<(), Error> {
        let (mut writes, mut gone) = (Vec::new(), Vec::new());
        for path in &self.done {
            let Some((before, after)) = self.files.get(path) else { continue };
            if files::read(path)? != *after {
                continue;
            }
            match before {
                Some(bytes) => writes.push((path.clone(), bytes.clone())),
                None => gone.push(path.clone()),
            }
        }
        write_encoded(folder, &writes, &gone, None)
    }
}

/// An edit of one item with an existing split header has one atomic
/// replacement. Keep readers out until the flush succeeds or is undone.
/// Creating a header and changing several files still need a journal.
/// (Only for `copies::files::save_own`, the way in for every change of this computer's items.)
pub(super) fn save_one(store: &store::Store, owner: &str, item: &Value) -> Result<bool, Error> {
    let folder = store.root.join("queues");
    if !split_owner(&folder, owner)? {
        return Ok(false);
    }
    let (path, bytes) = encoded_item(&folder, owner, item)?;
    let id = item["id"].as_str().expect("a valid item");
    check_untouched(&folder, owner, [id])?;
    let before = memory::row(&folder, owner, id)?;
    if before.as_ref().is_some_and(|row| row.value == *item) {
        return Ok(true);
    }
    let _transition = store.transition_guard();
    if let Err(error) = replace_checked(&path, &bytes, &files_of(&folder, owner, [id])) {
        if matches!(error, Error::Busy) {
            return Err(error);
        }
        // An error can follow a successful rename. Undo only that item.
        let before = before.map(|row| encoded_item(&folder, owner, &row.value)).transpose()?.map(|(_, bytes)| bytes);
        let change = Change {
            files: BTreeMap::from([(path.clone(), (before, Some(bytes)))]),
            done: BTreeSet::from([path]),
        };
        if let Err(undo) = change.take_back(&folder) {
            eprintln!("Work Queue: couldn't roll back a refused edit of {owner}'s item ({undo}).");
        }
        return Err(error);
    }
    Ok(true)
}

fn header_fields(owner: &str, mut fields: Fields) -> Fields {
    fields.insert("owner".into(), owner.into());
    fields.remove("items");
    fields
}

fn write_header(path: &Path, owner: &str, fields: Fields) -> Result<(), Error> {
    store::write(path, HEADER, header_fields(owner, fields))?;
    Ok(())
}

/// Called with the queue writer lock. A failed conversion can be retried from
/// the unchanged owner document. No old writer can run once the trial is over.
pub(super) fn upgrade_folder(folder: &Path) -> Result<(), Error> {
    // (The whole folder is made over once: from what's there this moment.)
    memory::plan_whole(folder)?;
    for path in owner_files(folder)? {
        let owner = path.file_stem().unwrap().to_str().unwrap();
        let Some(header) = header(&path, owner)? else {
            continue;
        };
        if header.record.version < 2 {
            upgrade_owner(&path, owner, header.record.fields.clone())?;
        }
    }
    Ok(())
}

fn upgrade_owner(path: &Path, owner: &str, fields: Fields) -> Result<(), Error> {
    let folder = path.parent().unwrap();
    let rows = store::array(fields.get("items"));
    // COMPAT(2027-03-11): Legacy reads and duplicate repair keep the first row within an owner.
    // Preserve that same visible winner rather than making the queue uneditable.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    let mut seen = BTreeSet::new();
    // Clean leftovers from a conversion interrupted before the header commit.
    write_batch(folder, Vec::new(), &item_files(folder, owner)?, None)?;
    // COMPAT(2027-03-11): (Flushed by the batch, as a copy's are (#5567): until the header below is written, the
    // legacy file is what's read, and an interrupted conversion starts again from it.)
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    let mut items = Vec::new();
    for row in rows {
        let id = row["id"].as_str().expect("validated legacy row");
        if seen.insert(id) {
            let (path, fields) = item_file(folder, owner, row)?;
            items.push((path, QUEUE, fields));
        }
    }
    let mut items = items.into_iter().peekable();
    while items.peek().is_some() {
        write_batch(folder, items.by_ref().take(BATCH).collect(), &[], None)?;
    }
    // (Its rows are in this file until now: one changed meanwhile isn't written over.)
    let bytes = serde_json::to_vec(&HEADER.encode(header_fields(owner, fields))).map_err(io::Error::other)?;
    replace_checked(path, &bytes, &[path.to_owned()])
}

/// These owners' files, each with all its rows in it (`encoded_owner`).
pub(super) fn save_whole_owners<'a>(
    folder: &Path,
    owners: impl IntoIterator<Item = (&'a str, &'a [Value])>,
    change: Option<&mut Change>,
) -> Result<(), Error> {
    let (mut writes, mut gone) = (Vec::new(), Vec::new());
    for (owner, rows) in owners {
        match encoded_owner(folder, owner, rows)? {
            (path, Some(bytes)) => writes.push((path, bytes)),
            (path, None) => gone.push(path),
        }
    }
    write_encoded(folder, &writes, &gone, change)
}

/// An owner's rows, each in a file of its own.
pub(super) fn save_owner(path: &Path, owner: &str, fields: Fields) -> Result<(), Error> {
    let before = read_owner(path, owner)?;
    let folder = path.parent().unwrap();
    let rows = store::array(fields.get("items"));
    let old = before
        .as_ref()
        .map(|f| store::array(f.get("items")))
        .unwrap_or_default();
    if before.is_none() {
        // A transition already fences the new owner. Publish its header
        // before any shard so a cut after the first write can be replayed.
        let patch = OwnerPatch::between(&[], rows)?;
        set_aside_items(folder, owner)?;
        write_header(path, owner, fields)?;
        return apply_patch(folder, owner, &patch);
    }
    if !header(path, owner)?.is_some_and(|header| header.record.version == 2) {
        // COMPAT(2027-03-11): A legacy owner remains authoritative until its header commits.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        map_rows(rows)?;
        let gone = item_files(folder, owner)?;
        let removed = gone.iter().try_for_each(|file| files::remove_file_synced(file));
        store::wrote_files(gone.iter().map(|file| file.as_path()));
        removed?;
        for row in rows {
            write_item(folder, owner, row)?;
        }
        write_header(path, owner, fields)?;
        return Ok(());
    }
    let patch = OwnerPatch::between(old, rows)?;
    apply_patch(folder, owner, &patch)?;
    Ok(())
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct OwnerPatch {
    pub(super) put: Vec<Value>,
    pub(super) remove: Vec<String>,
}

/// `rows` by ID: of one that's there twice, the first, which is the one shown.
fn first_rows<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Result<BTreeMap<&'a str, &'a Value>, Error> {
    let mut seen = BTreeSet::new();
    map_rows(rows.into_iter().filter(|row| row["id"].as_str().is_none_or(|id| seen.insert(id))))
}

impl OwnerPatch {
    pub(super) fn between<'a, 'b>(
        before: impl IntoIterator<Item = &'a Value>,
        after: impl IntoIterator<Item = &'b Value>,
    ) -> Result<Self, Error> {
        let old = first_rows(before)?;
        let new = first_rows(after)?;
        Ok(Self {
            put: new
                .iter()
                .filter(|(id, row)| old.get(*id) != Some(*row))
                .map(|(_, row)| (*row).clone())
                .collect(),
            remove: old
                .keys()
                .filter(|id| !new.contains_key(*id))
                .map(|id| (*id).to_owned())
                .collect(),
        })
    }
    pub(super) fn empty(&self) -> bool {
        self.put.is_empty() && self.remove.is_empty()
    }
    /// The items it puts or removes.
    pub(super) fn ids(&self) -> impl Iterator<Item = &str> {
        self.put.iter().filter_map(|row| row["id"].as_str()).chain(self.remove.iter().map(String::as_str))
    }
    pub(super) fn validate(&self) -> Result<(), Error> {
        map_rows(&self.put)?;
        let mut ids = BTreeSet::new();
        if self
            .remove
            .iter()
            .any(|id| !store::item_id(id) || !ids.insert(id))
        {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "Invalid Work Queue removal").into(),
            );
        }
        Ok(())
    }
}

/// Idempotent replay. A new owner header is published before its first item;
/// the surrounding copy transition journal fences any incomplete replay.
pub(super) fn apply_patch(folder: &Path, owner: &str, patch: &OwnerPatch) -> Result<(), Error> {
    patch.validate()?;
    if !store::owner_id(owner) {
        return Err(invalid(folder));
    }
    let path = owner_path(folder, owner);
    match header(&path, owner)? {
        Some(header) if header.record.version < 2 => upgrade_owner(&path, owner, header.record.fields.clone())?,
        None if patch.put.is_empty() => return Ok(()),
        None => {
            set_aside_items(folder, owner)?;
            write_header(&path, owner, Fields::new())?
        }
        _ => {}
    }
    for row in &patch.put {
        write_item(folder, owner, row)?;
    }
    for id in &patch.remove {
        let gone = item_path(folder, owner, id);
        let removed = files::remove_file_synced(&gone);
        store::wrote_files([gone.as_path()]);
        removed?;
    }
    // Keep an empty owner header as a format fence, except on authority retirement.
    Ok(())
}

/// How many item files are written before they're flushed together.
const BATCH: usize = 256;

/// The patches of a journaled transition (`copies::files`), each owner's as `apply_patch` makes
/// it, but flushed by the batch (`write_atomic_batch`) rather than each file and its folder on
/// their own: a first copy of 344 items took over 30 s that way (#5567). Until the journal is
/// removed, a crash may leave any of them old or new: its replay writes them all again, and
/// reads take those rows from the journal (`owner_rows_except`). New owners' headers are
/// in place before any item, as an item without its header belongs to no queue.
/// With `change` (one made here now, not a replay), each batch looks once more for outside edits.
pub(super) fn apply_patches(
    folder: &Path,
    patches: &BTreeMap<String, OwnerPatch>,
    mut change: Option<&mut Change>,
) -> Result<(), Error> {
    for (owner, patch) in patches {
        if !store::owner_id(owner) {
            return Err(invalid(folder));
        }
        patch.validate()?;
    }
    let mut headers = Vec::new();
    let mut owners = Vec::new();
    for (owner, patch) in patches {
        let path = owner_path(folder, owner);
        match header(&path, owner)? {
            Some(header) if header.record.version < 2 => upgrade_owner(&path, owner, header.record.fields.clone())?,
            None if patch.put.is_empty() => continue,
            None => {
                set_aside_items(folder, owner)?;
                headers.push((path, HEADER, header_fields(owner, Fields::new())));
            }
            _ => {}
        }
        owners.push((owner, patch));
    }
    // (Nothing to write, as in an empty first copy: its folder may not even be there.)
    if owners.is_empty() {
        return Ok(());
    }
    write_batch(folder, headers, &[], change.as_deref_mut())?;
    kill::reached(folder, "headers");
    let mut items = Vec::new();
    for (owner, patch) in &owners {
        for row in &patch.put {
            let (path, fields) = item_file(folder, owner, row)?;
            items.push((path, QUEUE, fields));
        }
    }
    let gone: Vec<_> = owners
        .iter()
        .flat_map(|(owner, patch)| patch.remove.iter().map(|id| item_path(folder, owner, id)))
        .collect();
    let mut items = items.into_iter().peekable();
    while items.peek().is_some() {
        write_batch(folder, items.by_ref().take(BATCH).collect(), &[], change.as_deref_mut())?;
    }
    for batch in gone.chunks(BATCH) {
        write_batch(folder, Vec::new(), batch, change.as_deref_mut())?;
    }
    // (The folder's own entry, once: it may have been made for these.)
    files::sync_folder_through(folder, folder.parent().expect("queue folder parent"))?;
    Ok(())
}

fn write_batch(
    folder: &Path,
    writes: Vec<(PathBuf, ObjectFormat, Fields)>,
    gone: &[PathBuf],
    change: Option<&mut Change>,
) -> Result<(), Error> {
    if writes.is_empty() && gone.is_empty() {
        return Ok(());
    }
    let writes = writes
        .into_iter()
        .map(|(path, format, fields)| Ok((path, serde_json::to_vec(&format.encode(fields)).map_err(io::Error::other)?)))
        .collect::<Result<Vec<_>, Error>>()?;
    write_encoded(folder, &writes, gone, change)
}

fn write_encoded(
    folder: &Path,
    writes: &[(PathBuf, Vec<u8>)],
    gone: &[PathBuf],
    change: Option<&mut Change>,
) -> Result<(), Error> {
    if writes.is_empty() && gone.is_empty() { return Ok(()); }
    let ours: Option<Vec<_>> = change.is_some()
        .then(|| writes.iter().map(|(path, _)| path).chain(gone).cloned().collect());
    finish_batch(folder, change, |done| checked(
        || ours.map_or(Ok(()), |ours| {
            kill::reached(folder, "drafted");
            check_files(&ours)
        }),
        |check| files::write_atomic_batch_checked(folder, writes, gone, check, done),
    ))
}

/// A batch's files as `publish` replaces them: read again, and kept as done by `change`.
fn finish_batch(
    folder: &Path,
    change: Option<&mut Change>,
    publish: impl FnOnce(&mut dyn FnMut(&Path)) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut done = Vec::new();
    let written = publish(&mut |path| {
        done.push(path.to_owned());
        kill::reached(folder, "replaced");
    });
    // (Only those: a file it didn't come to may be another program's edit, found and not ours.)
    store::wrote_files(done.iter().map(PathBuf::as_path));
    if let Some(change) = change {
        change.done.extend(done);
    }
    written?;
    kill::reached(folder, "flushed");
    Ok(())
}

/// Replaces the files of a change drafted before the queue's lock was taken (`PreparedBatch`).
pub(super) fn publish_prepared(folder: &Path, drafts: files::PreparedBatch, change: &mut Change) -> Result<(), Error> {
    let paths: Vec<_> = change.files.keys().cloned().collect();
    check_files(&paths)?;
    finish_batch(folder, Some(change), |done| Ok(drafts.publish(done)?))
}

/// Where a test stops a transition as a crash would: a process paused at one of these is killed
/// (`copies::files` tests). Each is named for what has just happened.
pub(super) mod kill {
    use std::path::Path;
    #[cfg(test)]
    type Hook = std::sync::Arc<dyn Fn(&str) + Send + Sync>;
    #[cfg(test)]
    static HOOKS: std::sync::Mutex<Vec<(std::path::PathBuf, Hook)>> = std::sync::Mutex::new(Vec::new());

    /// Calls `hook` at each point a transition under `root` reaches, in any thread.
    #[cfg(test)]
    pub fn at(root: &Path, hook: impl Fn(&str) + Send + Sync + 'static) {
        HOOKS.lock().unwrap().push((root.to_owned(), std::sync::Arc::new(hook)));
    }

    /// Calls `act` once: the `nth` time a transition under `root` reaches `point`.
    #[cfg(test)]
    pub fn once(root: &Path, point: &'static str, nth: usize, act: impl Fn() + Send + Sync + 'static) {
        let times = std::sync::atomic::AtomicUsize::new(0);
        at(root, move |reached| {
            if reached == point && times.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == nth {
                act();
            }
        });
    }

    #[cfg(test)]
    pub fn reached(path: &Path, point: &str) {
        let hooks: Vec<Hook> = HOOKS.lock().unwrap().iter()
            .filter(|(root, _)| path.starts_with(root))
            .map(|(_, hook)| hook.clone())
            .collect();
        for hook in hooks {
            hook(point);
        }
    }

    #[cfg(not(test))]
    #[inline(always)]
    pub fn reached(_: &Path, _: &str) {}
}

pub(super) fn remove_owner(path: &Path, owner: &str) -> Result<(), Error> {
    let gone = item_files(path.parent().unwrap(), owner)?;
    let removed = (|| {
        for file in &gone {
            files::remove_file_synced(file)?;
        }
        files::remove_file_synced(path)
    })();
    store::wrote_files(gone.iter().map(|file| file.as_path()).chain([path]));
    removed?;
    Ok(())
}

pub(super) fn seal_item(folder: &Path, owner: &str, id: &str) -> Result<(), Error> {
    let path = owner_path(folder, owner);
    if header(&path, owner)?.is_some_and(|header| header.record.version == 2) {
        files::seal_file(&item_path(folder, owner, id))?;
    } else {
        files::seal_file(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::{migration, store::Store};

    /// One that can't be opened just now (here, without permission) is to be tried again; only one
    /// whose contents are damaged is to be restored.
    #[cfg(unix)]
    #[test]
    fn an_owner_file_that_cant_be_opened_just_now_is_not_called_damaged() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("queues");
        files::create_private_dirs(&folder).unwrap();
        let path = folder.join("usr_you.json");
        write_header(&path, "usr_you", Fields::new()).unwrap();
        let message = |path: &Path| match read_owner(path, "usr_you") {
            Err(Error::Migration(message)) => message,
            other => panic!("expected a refusal, got {other:?}"),
        };
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&path).is_err() {
            assert!(message(&path).contains("can't be read just now, so nothing was changed: try again"));
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        files::write_atomic(&path, br#"{"formatVersion":2,"owner":"usr_you""#).unwrap();
        assert!(message(&path).contains("restore the file before trying again"));
    }

    #[test]
    fn an_interrupted_conversion_restarts_from_the_legacy_owner_not_its_staged_files() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let folder = store.root.join("queues");
        let path = folder.join("usr_you.json");
        let row = json!({"id":"wqi_00000000000000000001","title":"Kept","status":"done"});
        store::write(
            &path,
            QUEUE,
            Fields::from_iter([
                ("owner".into(), "usr_you".into()),
                ("items".into(), json!([row])),
            ]),
        )
        .unwrap();
        files::write_atomic(
            &store.root.join("model.json"),
            br#"{"formatVersion":1,"model":3}"#,
        )
        .unwrap();
        let mut stale = row.clone();
        stale["title"] = "Stale".into();
        write_item(&folder, "usr_you", &stale).unwrap();
        assert_eq!(store.shared_items().unwrap()[0].title, "Kept");
        let _lock =
            store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        migration::upgrade_storage_locked(&store.root).unwrap();
        assert_eq!(
            read_owner(&path, "usr_you").unwrap().unwrap()["items"],
            json!([row])
        );
        assert_eq!(store.shared_items().unwrap()[0].title, "Kept");
        assert_eq!(
            files::read_json::<Value>(&store.root.join("model.json"))
                .unwrap()
                .unwrap()["itemFilesReady"],
            true
        );
    }

    #[test]
    fn an_item_file_without_its_owner_is_read_past_set_aside_and_never_revived() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let folder = store.root.join("queues");
        files::write_atomic(
            &store.root.join("model.json"),
            br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#,
        )
        .unwrap();
        let row = json!({"id":"wqi_00000000000000000001","title":"Handed","status":"todo"});
        let patch = |rows: &[Value]| OwnerPatch::between(&[], rows).unwrap();
        apply_patch(&folder, "ses_other", &patch(&[row.clone()])).unwrap();
        // What a handoff before #5562's fix left behind.
        let mut stale = row.clone();
        stale["title"] = "Stale".into();
        write_item(&folder, "ses_lead", &stale).unwrap();
        let kept = store.shared_items().unwrap();
        assert_eq!(
            kept.iter().map(|item| (item.owner.as_str(), item.title.as_str())).collect::<Vec<_>>(),
            [("ses_other", "Handed")]
        );
        set_aside_ownerless(&folder).unwrap();
        let aside = store.root.join("aside/ownerless").join(item_path(&folder, "ses_lead", "wqi_00000000000000000001").file_name().unwrap());
        assert_eq!(QUEUE.read(&aside).unwrap().unwrap().fields["items"][0]["title"], "Stale");
        // Even unswept, a new header for that owner sets its old files aside first.
        write_item(&folder, "ses_lead", &stale).unwrap();
        let fresh = json!({"id":"wqi_00000000000000000002","title":"Fresh","status":"todo"});
        apply_patch(&folder, "ses_lead", &patch(&[fresh])).unwrap();
        let lead = read_owner(&folder.join("ses_lead.json"), "ses_lead").unwrap().unwrap();
        assert_eq!(store::array(lead.get("items")).len(), 1);
        assert_eq!(lead["items"][0]["title"], "Fresh");
    }

    #[test]
    fn a_legacy_duplicate_keeps_the_first_visible_item_and_can_be_edited() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let path = store.root.join("queues/usr_you.json");
        let first = json!({"id":"wqi_00000000000000000001","title":"First","status":"todo","restoreReview":"review-1"});
        let duplicate =
            json!({"id":"wqi_00000000000000000001","title":"Duplicate","status":"todo"});
        store::write(
            &path,
            QUEUE,
            Fields::from_iter([
                ("owner".into(), "usr_you".into()),
                ("items".into(), json!([first, duplicate])),
            ]),
        )
        .unwrap();
        migration::migrate(&store.root).unwrap();
        assert_eq!(store.shared_items().unwrap()[0].title, "First");
        let _lock =
            store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        migration::upgrade_storage_locked(&store.root).unwrap();
        let rows = read_owner(&path, "usr_you").unwrap().unwrap();
        assert_eq!(rows["items"], json!([first]));
        let mut changed = first;
        changed["title"] = "Edited".into();
        super::super::copies::files::save_local_owner(
            &store,
            "usr_you",
            store::array(rows.get("items")),
            &[changed],
        )
        .unwrap();
        let kept = store.shared_items().unwrap();
        assert_eq!(kept[0].title, "Edited");
        assert_eq!(kept[0].saved["restoreReview"], "review-1");
    }
}
