//! What the copies keep on disk: the main's count of its changes (`main.json`), a member's read
//! copy of the main's items (`copy/queues/<owner>.json`, in the queue files' own format) and how
//! far it goes (`copy/state.json`).

use crate::queue::{memory, store::{self, Error, Store}, storage::{self, Change, OwnerPatch}, migration};
use kuvo_store::{files as disk, format::{Fields, ObjectFormat}};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

const STATE: ObjectFormat = ObjectFormat::additive("Work Queue copy state");

/// How far a copy goes: the main it copies, that main's term (the setup's epoch while it is the
/// main) and the count of its changes in that term.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub setup: String,
    pub main: String,
    pub term: u64,
    pub seq: u64,
}

impl Mark {
    /// Which of two copies goes further: a later term, then more changes in it.
    pub fn position(&self) -> (u64, u64) {
        (self.term, self.seq)
    }
}

/// The main's own count: its term, its changes in it, and whether it caught up before taking writes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MainMark {
    pub setup: String,
    pub term: u64,
    pub seq: u64,
    pub ready: bool,
}

/// An item as it's kept: its queue (the owner's file) and its saved fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub owner: String,
    pub item: Value,
}

impl Row {
    pub fn id(&self) -> Option<&str> {
        self.item["id"].as_str()
    }

    fn changed_at(&self) -> f64 {
        let at = |value: &Value| value["at"].as_f64().unwrap_or(0.0);
        at(&self.item["updated"]).max(at(&self.item["removed"]))
    }
}

pub fn copy_folder(store: &Store) -> PathBuf {
    store.root.join("copy")
}

pub fn copy_queues(store: &Store) -> PathBuf {
    copy_folder(store).join("queues")
}

fn own_queues(store: &Store) -> PathBuf {
    store.root.join("queues")
}

fn read_state<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, Error> {
    let Some(record) = STATE.read(path)? else { return Ok(None) };
    Ok(Some(serde_json::from_value(Value::Object(record.fields)).map_err(io::Error::other)?))
}

fn write_state<T: Serialize>(path: &Path, value: &T) -> Result<(), Error> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let fields: Fields = serde_json::from_value(json!(value)).map_err(io::Error::other)?;
    kuvo_store::files::write_atomic(path, &serde_json::to_vec(&STATE.encode(fields)).map_err(io::Error::other)?)?;
    Ok(())
}

pub fn read_mark(store: &Store) -> Option<Mark> {
    checked_mark(store).ok().flatten()
}

pub fn checked_mark(store: &Store) -> Result<Option<Mark>, Error> {
    read_state(&copy_folder(store).join("state.json"))
}

pub fn write_mark(store: &Store, mark: &Mark) -> Result<(), Error> {
    write_state(&copy_folder(store).join("state.json"), mark)
}

pub fn read_main(store: &Store) -> Option<MainMark> {
    checked_main(store).ok().flatten()
}

pub fn checked_main(store: &Store) -> Result<Option<MainMark>, Error> {
    read_state(&store.root.join("main.json"))
}

pub fn write_main(store: &Store, mark: &MainMark) -> Result<(), Error> {
    write_state(&store.root.join("main.json"), mark)
}

/// The optional fingerprint cache is not authority. Write it before the
/// small authoritative mark, and use it only when both name the exact same
/// position. An interrupted write or a rollback to an older box may leave it
/// unmatched, in which case the next publish renews the whole copy once.
#[derive(Serialize, Deserialize)]
struct Counted {
    position: MainMark,
    rows: HashMap<String, String>,
    /// Counted by a release that never counts from 0 again in its term. One that did (before this
    /// field) may have left members holding its position with other rows than its: the first count
    /// on renews the whole copy once, as an unmatched cache does.
    #[serde(default)]
    counts_on: bool,
    /// The computers known to follow this count: one of them at `position` got there by it. Absent
    /// in what an earlier release wrote, which took any computer at `position` as holding these rows:
    /// none is known then, and each still there gets the whole queue once.
    #[serde(default)]
    known: Vec<String>,
}

fn counted_path(store: &Store) -> PathBuf {
    store.root.join("main-counted.json")
}

/// The fingerprints counted at `mark`, and the computers known to follow that count.
pub fn counted(store: &Store, mark: &MainMark) -> Option<(HashMap<String, String>, Vec<String>)> {
    let counted: Counted = read_state(&counted_path(store)).ok().flatten()?;
    (counted.counts_on && counted.position == *mark).then_some((counted.rows, counted.known))
}

/// Prepare and flush the fingerprint file without the writer lock. Only its
/// rename and the small authority mark must commit together, in that order.
/// A crash between them leaves a mismatched cache, ignored by `counted`.
pub fn write_counted(
    store: &Store,
    mark: &MainMark,
    rows: HashMap<String, String>,
    known: Vec<String>,
    expected: Option<&MainMark>,
    still_main: impl FnOnce() -> bool,
) -> Result<(), Error> {
    let cache = Counted {
        position: mark.clone(),
        rows,
        counts_on: true,
        known,
    };
    let fields = serde_json::from_value(json!(cache)).map_err(io::Error::other)?;
    let bytes = serde_json::to_vec(&STATE.encode(fields)).map_err(io::Error::other)?;
    let mark_write = if expected != Some(mark) {
        let fields = serde_json::from_value(json!(mark)).map_err(io::Error::other)?;
        let bytes = serde_json::to_vec(&STATE.encode(fields)).map_err(io::Error::other)?;
        Some(disk::PreparedBatch::new(&store.root, &store.root, vec![(store.root.join("main.json"), bytes)])?)
    } else { None };
    let mut guard = None;
    disk::write_atomic_checked(&counted_path(store), &bytes, || {
        guard = Some(store::QueueLock::take(&store.root, std::time::Duration::from_secs(3))?);
        if !still_main()
            || transition_pending(store).map_err(io::Error::other)?
            || checked_main(store).map_err(io::Error::other)?.as_ref() != expected
        {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        migration::current(&store.root).map_err(io::Error::other)?;
        Ok(())
    })?;
    if let Some(draft) = mark_write {
        // The counted file just sealed this folder's entire ancestry.
        draft.publish(|_| {})?;
    }
    Ok(())
}

pub fn remove_main(store: &Store) -> Result<(), Error> {
    disk::remove_file_synced(&counted_path(store))?;
    disk::remove_file_synced(&store.root.join("main.json"))?;
    Ok(())
}

/// Every item in a folder of queue files, as saved.
fn load(folder: &Path) -> Result<BTreeMap<String, Vec<Value>>, Error> {
    let mut queues = BTreeMap::new();
    for file in storage::owner_files(folder)? {
        let Some(owner) = file
            .file_stem()
            .and_then(|name| name.to_str())
            .filter(|name| store::owner_id(name))
        else {
            continue;
        };
        let Some(fields) = store::read_owner_fields(&file, owner)? else {
            continue;
        };
        let items = store::array(fields.get("items")).to_vec();
        queues.insert(owner.to_owned(), items);
    }
    Ok(queues)
}

/// Writes these queues, each with exactly these rows (an empty one is removed).
fn save(folder: &Path, changes: &Changes, change: Option<&mut Change>) -> Result<(), Error> {
    fs::create_dir_all(folder)?;
    let root = if folder.parent().unwrap().file_name().is_some_and(|name| name == "copy") {
        folder.parent().unwrap().parent().unwrap()
    } else {
        folder.parent().unwrap()
    };
    let split = migration::split(root)?;
    let mut whole = Vec::new();
    for (owner, items) in changes {
        if !split && !storage::split_owner(folder, owner)? {
            whole.push((owner.as_str(), items.as_slice()));
            continue;
        }
        storage::save_owner(&folder.join(format!("{owner}.json")), owner, Fields::from_iter([
            ("owner".into(), owner.clone().into()),
            ("items".into(), items.clone().into()),
        ]))?;
    }
    storage::save_whole_owners(folder, whole, change)?;
    disk::sync_folder_through(folder, folder.parent().expect("queue folder parent"))?;
    Ok(())
}

fn rows_of(queues: BTreeMap<String, Vec<Value>>) -> Vec<Row> {
    queues
        .into_iter()
        .flat_map(|(owner, items)| {
            items.into_iter().map(move |item| Row {
                owner: owner.clone(),
                item,
            })
        })
        .filter(|row| row.id().is_some_and(store::item_id))
        .collect()
}

/// This computer's own items, as saved: on the main, the whole queue.
pub fn own_rows(store: &Store) -> Result<Vec<Row>, Error> {
    Ok(rows_of(load(&own_queues(store))?))
}

/// Items as rows of the queue, as saved.
pub fn item_rows(items: &[Arc<store::Item>]) -> Vec<Row> {
    items
        .iter()
        .map(|item| Row { owner: item.owner.clone(), item: Value::Object((*item.saved).clone()) })
        .collect()
}

/// The read copy, as saved.
pub fn copy_rows(store: &Store) -> Result<Vec<Row>, Error> {
    Ok(rows_of(load(&copy_queues(store))?))
}

/// Puts `rows` into a folder's queues and takes `gone` out. With `newer`, a row replaces one
/// already there only if it changed later (two computers' copies merged); otherwise the given row
/// is the truth (the main's change).
#[cfg(test)]
fn put(folder: &Path, rows: Vec<Row>, gone: &[String], newer: bool) -> Result<(), Error> {
    save(folder, &put_plan(folder, rows, gone, newer)?, None)
}

type Changes = BTreeMap<String, Vec<Value>>;
type Patches = BTreeMap<String, OwnerPatch>;

fn check_patches(folder: &Path, patches: &Patches) -> Result<(), Error> {
    patches.iter().try_for_each(|(owner, patch)| storage::check_untouched(folder, owner, patch.ids()))
}

fn patches(folder: &Path, changes: Changes) -> Result<Patches, Error> {
    let mut patches = BTreeMap::new();
    for (owner, rows) in changes {
        let before = store::read_owner_fields(&folder.join(format!("{owner}.json")), &owner)?.unwrap_or_default();
        let patch = OwnerPatch::between(store::array(before.get("items")), &rows)?;
        if !patch.empty() {
            patches.insert(owner, patch);
        }
    }
    Ok(patches)
}

/// `patches` as all the rows of their owners, for a queue not split into item files yet.
fn whole_owners(folder: &Path, patches: Patches) -> Result<Changes, Error> {
    patches.into_iter().map(|(owner, patch)| {
        let fields = storage::read_owner(&folder.join(format!("{owner}.json")), &owner)?.unwrap_or_default();
        let mut rows = store::array(fields.get("items")).to_vec();
        rows.retain(|row| !patch.remove.iter().any(|id| row["id"] == id.as_str()));
        for row in patch.put {
            let Some(at) = rows.iter().position(|kept| kept["id"] == row["id"]) else {
                rows.push(row);
                continue;
            };
            // (One that's there twice is the first, as it's shown: the others go.)
            let mut index = 0;
            rows.retain(|kept| {
                index += 1;
                index <= at + 1 || kept["id"] != row["id"]
            });
            rows[at] = row;
        }
        Ok((owner, rows))
    }).collect()
}

fn put_plan(folder: &Path, rows: Vec<Row>, gone: &[String], newer: bool) -> Result<Changes, Error> {
    let mut queues = load(folder)?;
    let mut at: HashMap<String, String> = HashMap::new();
    for (owner, items) in &queues {
        for item in items {
            if let Some(id) = item["id"].as_str() {
                at.insert(id.to_owned(), owner.clone());
            }
        }
    }
    let mut changed = BTreeSet::new();
    let mut take = |queues: &mut BTreeMap<String, Vec<Value>>, owner: &str, id: &str| -> Option<Value> {
        let items = queues.get_mut(owner)?;
        let index = items.iter().position(|item| item["id"] == id)?;
        changed.insert(owner.to_owned());
        let taken = items.remove(index);
        // (Any other of the same ID with it: the first is the one shown.)
        items.retain(|item| item["id"] != id);
        Some(taken)
    };
    for id in gone {
        if let Some(owner) = at.remove(id) {
            take(&mut queues, &owner, id);
        }
    }
    let mut changed_owners = Vec::new();
    for row in rows {
        let Some(id) = row.id().map(str::to_owned) else {
            continue;
        };
        if !store::owner_id(&row.owner) {
            continue;
        }
        if let Some(owner) = at.get(&id).cloned() {
            if newer {
                let kept = queues[&owner].iter().find(|item| item["id"] == id.as_str());
                let kept_at = kept.map_or(0.0, |item| Row { owner: owner.clone(), item: item.clone() }.changed_at());
                if kept_at >= row.changed_at() {
                    continue;
                }
            }
            take(&mut queues, &owner, &id);
        }
        at.insert(id, row.owner.clone());
        changed_owners.push(row.owner.clone());
        queues.entry(row.owner).or_default().push(row.item);
    }
    changed.extend(changed_owners);
    Ok(changed.into_iter().map(|owner| {
        let items = queues.remove(&owner).unwrap_or_default();
        (owner, items)
    }).collect())
}

/// The main's change, kept in the copy.
#[cfg(test)]
pub fn apply(store: &Store, rows: Vec<Row>, gone: &[String]) -> Result<(), Error> {
    put(&copy_queues(store), rows, gone, false)
}

/// The main's whole queue, in place of the copy.
#[cfg(test)]
pub fn replace(store: &Store, rows: Vec<Row>) -> Result<(), Error> {
    replace_at(&copy_queues(store), rows)
}

fn replace_at(folder: &Path, rows: Vec<Row>) -> Result<(), Error> {
    save(folder, &replace_plan(folder, rows)?, None)
}

fn replace_plan(folder: &Path, rows: Vec<Row>) -> Result<Changes, Error> {
    let mut before = load(folder)?;
    let mut queues: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut ids = std::collections::HashSet::new();
    for row in rows {
        if store::owner_id(&row.owner) && row.id().is_some_and(|id| ids.insert(id.to_owned())) {
            queues.entry(row.owner).or_default().push(row.item);
        }
    }
    for owner in before.keys() {
        queues.entry(owner.clone()).or_default();
    }
    queues.retain(|owner, rows| rows.is_empty() || before.remove(owner).as_ref() != Some(&*rows));
    Ok(queues)
}

pub fn apply_marked(store: &Store, mark: Mark, rows: Vec<Row>, gone: &[String]) -> Result<(), Error> {
    validate_rows(&rows)?;
    if migration::split(&store.root)? {
        // The main already sent a delta. Find only the old owners of these IDs
        // (before any overlay of unmerged local work), including handoffs.
        let mut desired: HashMap<&str, Option<&str>> = gone.iter().map(|id| (id.as_str(), None)).collect();
        desired.extend(
            rows.iter()
                .map(|row| (row.id().expect("validated row"), Some(row.owner.as_str()))),
        );
        let mut patches = Patches::new();
        let owners = store.copy_view()?.owners;
        for (id, destination) in desired {
            if let Some(owner) = owners.get(id)
                && destination != Some(owner.as_ref())
            {
                patches.entry(owner.to_string()).or_default().remove.push(id.to_owned());
            }
        }
        for row in rows {
            patches.entry(row.owner).or_default().put.push(row.item);
        }
        let transition = Transition::CopyItems { mark, patches, gone: gone.to_vec() };
        return begin_transition(store, transition, main_decides, None);
    }
    let changes = put_plan(&copy_queues(store), rows, gone, false)?;
    begin_transition(store, copied(store, mark, changes, gone.to_vec())?, main_decides, None)
}

/// A change the main sends takes the place of whatever the copy has: what was changed in the copy
/// here meanwhile isn't this computer's to keep.
fn main_decides() -> Result<(), Error> {
    Ok(())
}

/// The main's whole queue in place of the copy. What this computer changed later than it, under an
/// earlier main, is kept until a durable copy from the new one proves it has those rows.
pub fn replace_marked(store: &Store, mark: Mark, rows: Vec<Row>) -> Result<(), Error> {
    validate_rows(&rows)?;
    let folder = copy_queues(store);
    memory::plan_whole(&folder)?;
    let setup = mark.setup.clone();
    let later = if checked_mark(store)?.is_some_and(|kept| kept.setup == setup && kept.term < mark.term) {
        newer_than(copy_rows(store)?, &rows)
    } else { Vec::new() };
    let transition = copied(store, mark, replace_plan(&folder, rows)?, Vec::new())?;
    begin_transition(store, transition, || {
        storage::check_folders(&[folder])?;
        // (Only once it goes ahead: of a refused one they'd be sent to the new main later, with
        // what was taken out meanwhile among them.)
        keep_merges(store, &setup, later)
    }, None)
}

fn copied(store: &Store, mark: Mark, changes: Changes, gone: Vec<String>) -> Result<Transition, Error> {
    Ok(if migration::split(&store.root)? {
        Transition::CopyItems { mark, patches: patches(&copy_queues(store), changes)?, gone }
    } else {
        Transition::Copy { mark, changes, gone }
    })
}

/// Authority changes are rare. Keep their exact final rows until both the
/// replacement and source retirement are durable. A replay cannot re-merge a
/// partially rewritten copy or resurrect a row removed by a newer main.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
enum Transition {
    StepDown { mark: Mark, rows: Vec<Row> },
    TakeOver { main: MainMark, rows: Vec<Row>, moved: bool, aside: Option<String> },
    Copy { mark: Mark, changes: Changes, #[serde(default)] gone: Vec<String> },
    OwnChanges { changes: Changes },
    CopyItems { mark: Mark, patches: Patches, gone: Vec<String> },
    OwnItems { patches: Patches },
}

/// What a pending transition makes of the queue's two folders once it's applied: what reads show
/// while it's written, or waits to be after a crash (`Store::stable_read`).
pub(in crate::queue) struct Pending {
    /// This computer's own queues (`queues`), where it changes them.
    pub own: Option<Folder>,
    /// The read copy (`copy/queues`), where it changes it.
    pub copy: Option<Folder>,
    /// The copy's mark once it's applied, where it changes it (`Some(None)`: the copy goes).
    pub mark: Option<Option<Mark>>,
    /// Items the main took out: an earlier main's rows of them are retired with it.
    pub gone: Vec<String>,
}

pub(in crate::queue) enum Folder {
    /// Each queue's rows put in and IDs taken out; the others as they are.
    Patched(Patches),
    /// The queues named with exactly these rows (none: it goes); the others as they are.
    Owners(Changes),
    /// Exactly these queues and rows.
    Exactly(Changes),
}

/// What the journal `bytes` makes of the queue.
pub(in crate::queue) fn pending_of(bytes: &[u8]) -> Result<Pending, Error> {
    let by_owner = |rows: Vec<Row>| {
        // (As `replace_plan` keeps them: the first of an ID, in a valid queue.)
        let mut queues = Changes::new();
        let mut ids = std::collections::HashSet::new();
        for row in rows {
            if store::owner_id(&row.owner) && row.id().is_some_and(|id| ids.insert(id.to_owned())) {
                queues.entry(row.owner).or_default().push(row.item);
            }
        }
        queues
    };
    let transition: Transition = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    let none = Pending { own: None, copy: None, mark: None, gone: Vec::new() };
    Ok(match transition {
        Transition::StepDown { mark, rows } => Pending {
            own: Some(Folder::Exactly(Changes::new())),
            copy: Some(Folder::Exactly(by_owner(rows))),
            mark: Some(Some(mark)),
            ..none
        },
        Transition::TakeOver { rows, .. } => Pending {
            own: Some(Folder::Exactly(by_owner(rows))),
            copy: Some(Folder::Exactly(Changes::new())),
            mark: Some(None),
            ..none
        },
        Transition::Copy { mark, changes, gone } => Pending { copy: Some(Folder::Owners(changes)), mark: Some(Some(mark)), gone, ..none },
        Transition::OwnChanges { changes } => Pending { own: Some(Folder::Owners(changes)), ..none },
        Transition::CopyItems { mark, patches, gone } => Pending { copy: Some(Folder::Patched(patches)), mark: Some(Some(mark)), gone, ..none },
        Transition::OwnItems { patches } => Pending { own: Some(Folder::Patched(patches)), ..none },
    })
}

pub(in crate::queue) fn transition_path(store: &Store) -> PathBuf {
    store.root.join("copy-transition.json")
}

pub fn transition_pending(store: &Store) -> Result<bool, Error> {
    match fs::symlink_metadata(transition_path(store)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub fn merged_rows(kept: Vec<Row>, incoming: Vec<Row>) -> Vec<Row> {
    let mut positions = HashMap::<String, usize>::new();
    let mut merged: Vec<Row> = Vec::new();
    for row in kept.into_iter().chain(incoming) {
        let Some(id) = row.id().map(str::to_owned) else { continue };
        if let Some(index) = positions.get(&id).copied() {
            if row.changed_at() > merged[index].changed_at() {
                merged[index] = row;
            }
        } else {
            positions.insert(id, merged.len());
            merged.push(row);
        }
    }
    merged
}

/// Makes a planned change of the queue's files. Its journal is what makes it, so `check` looks for
/// outside edits right before that's published: each says whether the files the change moves,
/// replaces or removes are still those it was planned from, and one it refuses wrote nothing. (A
/// journal once there is always finished, by a replay too, so nothing can be refused after it but a
/// change of this computer's own items, which is taken back: `save_own`.)
fn begin_transition(
    store: &Store,
    transition: Transition,
    check: impl FnOnce() -> Result<(), Error>,
    change: Option<&mut Change>,
) -> Result<(), Error> {
    let bytes = serde_json::to_vec(&transition).map_err(io::Error::other)?;
    storage::kill::reached(&store.root, "planned");
    {
        let _turn = store::journal_turn();
        storage::checked(check, |check| disk::write_atomic_checked(&transition_path(store), &bytes, check))?;
    }
    storage::kill::reached(&store.root, "journal");
    apply_transition(store, transition, change)
}

/// COMPAT(2027-03-11): Called under the writer lock, before the caller reads or changes either
/// authority. Both legacy owner journals and per-item journals can be replayed.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub fn recover_transition(store: &Store) -> Result<(), Error> {
    let path = transition_path(store);
    let Some(bytes) = disk::read(&path)? else { return Ok(()) };
    disk::sync_file_through(&path, &store.root)?;
    let transition: Transition = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    // Only an interrupted batch can have left drafts. An ordinary delta
    // never needs to walk the directory looking for them.
    let folder = match &transition {
        Transition::CopyItems { .. } => Some(copy_queues(store)),
        Transition::OwnItems { .. } => Some(own_queues(store)),
        _ => None,
    };
    if let Some(folder) = folder.filter(|path| path.is_dir()) {
        disk::sweep_drafts(&folder, std::time::Duration::ZERO)?;
    }
    apply_transition(store, transition, None)
}

fn apply_transition(store: &Store, transition: Transition, change: Option<&mut Change>) -> Result<(), Error> {
    let path = transition_path(store);
    let _transition = store.transition_guard();
    store::wrote_state(&store.root);
    match transition {
        Transition::StepDown { mark, rows } => {
            validate_rows(&rows)?;
            replace_at(&copy_queues(store), rows)?;
            write_mark(store, &mark)?;
            for file in storage::owner_files(&own_queues(store))? {
                let owner = file.file_stem().unwrap().to_str().unwrap();
                storage::remove_owner(&file, owner)?;
            }
            remove_main(store)?;
        }
        Transition::TakeOver { main, rows, moved, aside } => {
            validate_rows(&rows)?;
            if let Some(aside) = aside {
                archive_moved(store, &aside)?;
            }
            if moved {
                disk::remove_file_synced(&crate::queue::items::moved_path(store))?;
            }
            replace_at(&own_queues(store), rows)?;
            write_main(store, &main)?;
            remove_copy(store)?;
            disk::remove_file_synced(&merge_path(store, &main.setup))?;
        }
        Transition::Copy { mark, changes, gone } => {
            save_changes(&copy_queues(store), changes, None)?;
            write_mark(store, &mark)?;
            settle_merges(store, &mark.setup, &gone)?;
        }
        Transition::OwnChanges { changes } => save_changes(&own_queues(store), changes, change)?,
        Transition::CopyItems { mark, patches, gone } => {
            storage::apply_patches(&copy_queues(store), &patches, None)?;
            storage::kill::reached(&store.root, "patched");
            write_mark(store, &mark)?;
            settle_merges(store, &mark.setup, &gone)?;
            storage::kill::reached(&store.root, "marked");
        }
        Transition::OwnItems { patches } => storage::apply_patches(&own_queues(store), &patches, change)?,
    }
    let _turn = store::journal_turn();
    disk::remove_file_synced(&path)?;
    store::wrote_state(&store.root);
    Ok(())
}

/// A complete copy received during takeover. A higher position supersedes
/// a lower one (including removals). At the same position use the same
/// per-item rule as changes sent back to a new main.
#[derive(Clone)]
pub(super) struct Replica {
    pub(super) at: (u64, u64),
    pub(super) rows: Vec<Row>,
}

impl Replica {
    pub(super) fn new(at: (u64, u64), rows: Vec<Row>) -> Result<Self, Error> {
        validate_rows(&rows)?;
        Ok(Self { at, rows })
    }

    /// Both the takeover reply and the pages describe the same kind of
    /// snapshot, including edits waiting to be merged by the new main.
    pub(super) fn held(store: &Store, setup: &str) -> Result<Self, Error> {
        if let Some(mark) = checked_main(store)?.filter(|mark| mark.setup == setup) {
            memory::look_over(&own_queues(store))?;
            return Self::new((mark.term, mark.seq), own_rows(store)?);
        }
        memory::look_over(&copy_queues(store))?;
        let pending = pending_merges(store, setup)?;
        let Some(mark) = checked_mark(store)?.filter(|mark| mark.setup == setup) else {
            return Self::new((0, 0), pending);
        };
        Self::new(mark.position(), merged_rows(copy_rows(store)?, pending))
    }

    pub(super) fn identified(self) -> Result<(Self, super::CopyDigest), Error> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let mut rows: Vec<_> = self.rows.iter().collect();
        rows.sort_unstable_by(|a, b| a.id().cmp(&b.id()));
        for row in rows {
            // Include owner and unknown fields. Keep integer values exact
            // and ignore differences in file order and object key order.
            let mut value = json!(row);
            value.sort_all_objects();
            serde_json::to_writer(&mut hash, &value).map_err(io::Error::other)?;
        }
        Ok((self, hash.finalize().into()))
    }

    pub(super) fn combine(self, other: Self) -> Self {
        match other.at.cmp(&self.at) {
            std::cmp::Ordering::Greater => other,
            std::cmp::Ordering::Less => self,
            std::cmp::Ordering::Equal => Self { at: self.at, rows: merged_rows(self.rows, other.rows) },
        }
    }
}

/// Merge the furthest copies into this computer's queue before retiring
/// its read copy. A strictly older copy must not bring back dropped items.
pub(super) fn take_over(store: &Store, main: &MainMark, given: Option<Replica>) -> Result<(), Error> {
    recover_transition(store)?;
    let folders = plan_both(store)?;
    let kept = checked_mark(store)?;
    checked_main(store)?;
    let moved = crate::queue::items::moved_contents_unchanged_checked(store)?;
    let pending = pending_merges(store, &main.setup)?;
    // The first main (or an already-authoritative computer starting a new
    // term) has no copy to retire. Its own files are already authoritative;
    // don't rewrite them or fence ordinary startup reads.
    if given.is_none() && kept.is_none() && moved.is_none() && pending.is_empty() {
        match fs::symlink_metadata(copy_folder(store)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return write_main(store, main),
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
    }
    // Check every owner before retiring even a copy of them.
    let own = own_rows(store)?;
    let aside = if moved == Some(true) && own_queues(store).is_dir() {
        let mut at = kuvo_store::now_ms();
        loop {
            let name = format!("moved-{at}");
            match fs::symlink_metadata(store.root.join("aside").join(&name)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => break Some(name),
                Ok(_) => at += 1,
                Err(error) => return Err(error.into()),
            }
        }
    } else { None };
    let base = match (kept.filter(|mark| mark.setup == main.setup), given) {
        (Some(local), Some(other)) if local.position() >= other.at => {
            Replica::new(local.position(), copy_rows(store)?)?.combine(other).rows
        }
        (_, Some(other)) => other.rows,
        (Some(_), None) => copy_rows(store)?,
        (None, None) => Vec::new(),
    };
    let rows = merged_rows(
        if aside.is_some() { Vec::new() } else { own },
        merged_rows(base, pending),
    );
    let mut live = Vec::with_capacity(rows.len());
    for row in rows {
        if !crate::queue::items::has_deleted_receipt(store, row.id().expect("valid row"))? {
            live.push(row);
        }
    }
    let rows = live;
    begin_transition(
        store,
        Transition::TakeOver {
            main: main.clone(),
            rows,
            moved: moved.is_some(),
            aside,
        },
        || storage::check_folders(&folders),
        None,
    )
}

/// Where the whole queue changes hands, its files are moved, replaced and removed: from what's in
/// both its folders this moment.
fn plan_both(store: &Store) -> Result<[PathBuf; 2], Error> {
    let folders = [own_queues(store), copy_queues(store)];
    for folder in &folders {
        memory::plan_whole(folder)?;
    }
    Ok(folders)
}

/// Archive the old, already transferred local queue under the name chosen in
/// the journal. A retry after the rename must reseal both parents, not move a
/// newly published replacement into the archive a second time.
fn archive_moved(store: &Store, name: &str) -> Result<(), Error> {
    if !name.strip_prefix("moved-").is_some_and(|tail| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid moved queue archive name").into());
    }
    let folder = own_queues(store);
    let aside = store.root.join("aside").join(name);
    let target = aside.join("queues");
    disk::create_private_dirs(&aside)?;
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.is_dir() => {},
        Ok(_) => return Err(io::Error::from(io::ErrorKind::NotADirectory).into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => disk::replace_synced(&folder, &target)?,
        Err(error) => return Err(error.into()),
    }
    memory::look_again(&folder);
    disk::sync_folder_through(&aside, &store.root)?;
    Ok(())
}

fn validate_rows(rows: &[Row]) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    if rows.iter().any(|row| !store::owner_id(&row.owner) ||
        !row.id().is_some_and(|id| store::item_id(id) && seen.insert(id)) || !row.item["title"].is_string()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid saved Work Queue row").into());
    }
    Ok(())
}

fn save_changes(folder: &Path, changes: Changes, change: Option<&mut Change>) -> Result<(), Error> {
    if changes.keys().any(|owner| !store::owner_id(owner)) ||
        changes.values().flatten().any(|item| !item["id"].as_str().is_some_and(store::item_id) || !item["title"].is_string()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid saved Work Queue changes").into());
    }
    save(folder, &changes, change)
}

/// Rows from an earlier main are only retired when the current main's durable
/// copy shows the same row (or a later edit). The file is scoped to the setup:
/// another setup must neither see nor send these rows.
fn merge_path(store: &Store, setup: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    store.root.join("copy-merges").join(hex::encode(Sha256::digest(setup.as_bytes())) + ".json")
}

pub fn pending_merges(store: &Store, setup: &str) -> Result<Vec<Row>, Error> {
    let path = merge_path(store, setup);
    let Some(bytes) = disk::read(&path)? else { return Ok(Vec::new()) };
    let rows: Vec<Row> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    validate_rows(&rows)?;
    Ok(rows)
}

pub fn keep_merges(store: &Store, setup: &str, rows: Vec<Row>) -> Result<(), Error> {
    if rows.is_empty() { return Ok(()) }
    let rows = merged_rows(pending_merges(store, setup)?, rows);
    validate_rows(&rows)?;
    let bytes = serde_json::to_vec(&rows).map_err(io::Error::other)?;
    disk::write_atomic(&merge_path(store, setup), &bytes)?;
    Ok(())
}

fn settle_merges(store: &Store, setup: &str, gone: &[String]) -> Result<(), Error> {
    let pending = pending_merges(store, setup)?;
    if pending.is_empty() { return Ok(()) }
    let copy = copy_rows(store)?;
    let by_id: HashMap<_, _> = copy.iter().filter_map(|row| Some((row.id()?, row))).collect();
    let remaining: Vec<_> = pending.iter().filter(|row| {
        !row.id().is_some_and(|id| gone.iter().any(|gone| gone == id) ||
            by_id.get(id).is_some_and(|kept| kept.changed_at() >= row.changed_at()))
    }).collect();
    if remaining.is_empty() {
        disk::remove_file_synced(&merge_path(store, setup))?;
    } else if remaining.len() != pending.len() {
        disk::write_atomic(&merge_path(store, setup), &serde_json::to_vec(&remaining).map_err(io::Error::other)?)?;
    }
    Ok(())
}

/// An ID already permanently retired on the main must not be reintroduced
/// by a delayed merge retry. The exact row digest prevents a stale receipt
/// from dropping a different pending row.
#[derive(Serialize, Deserialize)]
pub struct RetiredMerge {
    id: String,
    digest: String,
}

fn row_digest(row: &Row) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(&json!(row)))
}

pub fn retire_merges(store: &Store, setup: &str, retired: &[RetiredMerge]) -> Result<(), Error> {
    let pending = pending_merges(store, setup)?;
    if pending.is_empty() { return Ok(()) }
    let remaining: Vec<_> = pending.iter().filter(|row|
        !retired.iter().any(|receipt| row.id() == Some(receipt.id.as_str()) && row_digest(row) == receipt.digest)
    ).collect();
    if remaining.len() != pending.len() {
        if remaining.is_empty() {
            disk::remove_file_synced(&merge_path(store, setup))?;
        } else {
            disk::write_atomic(&merge_path(store, setup), &serde_json::to_vec(&remaining).map_err(io::Error::other)?)?;
        }
        store::wrote_state(&store.root);
    }
    Ok(())
}

/// What `mine` has that `theirs` lacks, or changed later than it: what a computer that held the
/// queue under an earlier main gives the new one, so no change of its is lost.
pub fn newer_than(mine: Vec<Row>, theirs: &[Row]) -> Vec<Row> {
    let theirs: HashMap<&str, f64> = theirs
        .iter()
        .filter_map(|row| Some((row.id()?, row.changed_at())))
        .collect();
    mine.into_iter()
        .filter(|row| row.id().is_none_or(|id| theirs.get(id).is_none_or(|at| row.changed_at() > *at)))
        .filter(|row| row.id().is_some())
        .collect()
}

/// The one way a change of this computer's own items is saved, whatever it changes, in however many
/// queues: all of it or nothing. The files it replaces or removes are looked up before anything is
/// written and again right before each is replaced, so an edit made outside is never written over:
/// the change is refused then (`Error::Busy`), to be planned again from what's there.
pub(in crate::queue) fn save_own(store: &Store, mut patches: Patches) -> Result<(), Error> {
    patches.retain(|_, patch| !patch.empty());
    if patches.is_empty() { return Ok(()); }
    for (owner, patch) in &patches {
        if !store::owner_id(owner) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid Work Queue owner").into());
        }
        patch.validate()?;
    }
    if patches.len() == 1
        && let Some((owner, patch)) = patches.first_key_value()
        && let ([row], []) = (patch.put.as_slice(), patch.remove.as_slice())
        && storage::save_one(store, owner, row)?
    {
        return Ok(());
    }
    let folder = own_queues(store);
    check_patches(&folder, &patches)?;
    let ours: Vec<_> = patches.iter().flat_map(|(owner, patch)| storage::files_of(&folder, owner, patch.ids())).collect();
    // COMPAT(2027-03-11): During a keeper trial a queue can still use whole owner documents, which
    // the release before reads too.
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    let (transition, mut change) = if migration::split(&store.root)? {
        let change = Change::of_items(&folder, &patches)?;
        (Transition::OwnItems { patches }, change)
    } else {
        let changes = whole_owners(&folder, patches)?;
        let change = Change::of_owners(&folder, &changes)?;
        (Transition::OwnChanges { changes }, change)
    };
    begin_transition(store, transition, || storage::check_files(&ours), Some(&mut change))
        .inspect_err(|_| take_back(store, &change))
}

/// A refused edit must not be made later by replaying its journal: what it wrote is put back.
fn take_back(store: &Store, change: &Change) {
    // (Reads here wait the moment it takes rather than show, from the journal, the edit being
    // taken back. One it can't take back stays to be finished, and reads show it made.)
    let _turn = store::journal_turn();
    let undone = change.take_back(&own_queues(store)).and_then(|()| {
        disk::remove_file_synced(&transition_path(store))?;
        store::wrote_state(&store.root);
        Ok(())
    });
    if let Err(error) = undone {
        eprintln!("Work Queue: couldn't roll back a refused edit ({error}).");
    }
}

/// An owner's rows changed from `before` to `after`.
#[cfg(test)]
pub(in crate::queue) fn save_local_owner(store: &Store, owner: &str, before: &[Value], after: &[Value]) -> Result<(), Error> {
    save_own(store, Patches::from([(owner.into(), OwnerPatch::between(before, after)?)]))
}

/// `save_own` for a change of existing items planned without the writer lock: the item files and
/// the usual crash journal are drafted from the same snapshot. Before publishing, the writer checks
/// that this is still the current snapshot.
pub(in crate::queue) struct Replacements {
    pub(in crate::queue) patches: Patches,
    writes: Option<disk::PreparedBatch>,
    journal: Option<disk::PreparedBatch>,
}

impl Replacements {
    pub(in crate::queue) fn prepare(
        store: &Store,
        all: &[Arc<store::Item>],
        mut changed: BTreeMap<String, Value>,
    ) -> Result<Self, Error> {
        let folder = own_queues(store);
        let mut patches = Patches::new();
        let mut writes = Vec::new();
        for item in all {
            if changed.is_empty() { break; }
            let Some(row) = changed.remove(&item.id) else { continue };
            if row["id"] != item.id || !store::owner_id(&item.owner) {
                return Err(io::Error::from(io::ErrorKind::InvalidData).into());
            }
            let row = store::Item::read(&item.owner, &row)
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?.normalized();
            if row.as_object() == Some(&*item.saved) { continue; }
            writes.push(storage::encoded_item(&folder, &item.owner, &row)?);
            patches.entry(item.owner.clone()).or_default().put.push(row);
        }
        if !changed.is_empty() {
            return Err(io::Error::from(io::ErrorKind::InvalidData).into());
        }
        // Draft in the parent so the queues directory stamp still
        // identifies our snapshot. No item bytes are written under lock.
        let journal = if writes.len() > 1 {
            let transition = Transition::OwnItems { patches };
            let bytes = serde_json::to_vec(&transition).map_err(io::Error::other)?;
            let Transition::OwnItems { patches: rows } = transition else { unreachable!() };
            patches = rows;
            Some(disk::PreparedBatch::new(&store.root, &store.root, vec![(transition_path(store), bytes)])?)
        } else { None };
        let writes = if writes.is_empty() { None } else {
            disk::sync_parent(&folder)?;
            Some(disk::PreparedBatch::new(&store.root, &folder, writes)?)
        };
        Ok(Self { patches, writes, journal })
    }

    // Shared with recovery through the OwnItems journal. One file is
    // already atomic. A refused write restores only the affected files.
    pub(in crate::queue) fn commit(mut self, store: &Store) -> Result<(), Error> {
        let Some(writes) = self.writes.take() else { return Ok(()) };
        let folder = own_queues(store);
        for owner in self.patches.keys() {
            if !storage::split_owner(&folder, owner)? {
                return save_own(store, self.patches);
            }
        }
        let mut change = Change::of_items(&folder, &self.patches)?;
        let _transition = store.transition_guard();
        storage::kill::reached(&store.root, "planned");
        check_patches(&folder, &self.patches)?;
        let journaled = self.journal.is_some();
        let publish = |change: &mut Change| -> Result<(), Error> {
            if let Some(journal) = self.journal.take() {
                {
                    let _turn = store::journal_turn();
                    journal.publish(|_| {})?;
                }
                storage::kill::reached(&store.root, "journal");
            }
            storage::publish_prepared(&folder, writes, change)?;
            if journaled {
                let _turn = store::journal_turn();
                disk::write_atomic_batch(&store.root, &[], &[transition_path(store)], |_| {})?;
                store::wrote_state(&store.root);
            }
            Ok(())
        };
        publish(&mut change).inspect_err(|_| take_back(store, &change))
    }
}

/// Rows put into this computer's own queue as given, in place of the same items (moved to the
/// queue a row names, where that changed).
pub fn replace_own(store: &Store, rows: Vec<Row>) -> Result<(), Error> {
    put_own(store, rows, false)
}

fn put_own(store: &Store, rows: Vec<Row>, newer: bool) -> Result<(), Error> {
    let folder = own_queues(store);
    save_own(store, patches(&folder, put_plan(&folder, rows, &[], newer)?)?)
}

/// Rows put into this computer's own queue, each kept as it changed last.
pub fn merge_own(store: &Store, rows: Vec<Row>) -> Result<Vec<RetiredMerge>, Error> {
    validate_rows(&rows)?;
    let mut live = Vec::new();
    let mut retired = Vec::new();
    for row in rows {
        let id = row.id().expect("validated row");
        if crate::queue::items::has_deleted_receipt(store, id)? {
            retired.push(RetiredMerge { id: id.into(), digest: row_digest(&row) });
        } else {
            live.push(row);
        }
    }
    if !live.is_empty() {
        put_own(store, live, true)?;
    }
    Ok(retired)
}

/// A main that's no longer the main: its queue becomes its read copy (merged with any copy it has),
/// to be brought up to date by the new main.
pub fn step_down(store: &Store, mark: Mark) -> Result<(), Error> {
    recover_transition(store)?;
    let folders = plan_both(store)?;
    let rows = merged_rows(copy_rows(store)?, own_rows(store)?);
    begin_transition(store, Transition::StepDown { mark, rows }, || storage::check_folders(&folders), None)
}

pub fn remove_copy(store: &Store) -> Result<(), Error> {
    let _transition = store.transition_guard();
    // Retire the namespace in one move: recursive removal could otherwise
    // leave a surviving state.json naming a partially deleted copy.
    let copy = copy_folder(store);
    let retired = store.root.join(".copy-retired");
    disk::remove_tree_synced(&retired)?;
    match fs::symlink_metadata(&copy) {
        Ok(_) => disk::replace_synced(&copy, &retired)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {},
        Err(error) => return Err(error.into()),
    }
    memory::look_again(&copy);
    disk::remove_tree_synced(&retired)?;
    store::wrote_state(&store.root);
    Ok(())
}

/// Rows in pages of about `bytes` each, for mail.
pub fn pages(rows: Vec<Row>, bytes: usize) -> Vec<Vec<Row>> {
    let ends = page_ends(rows.iter().map(|row| row.item.to_string().len() + row.owner.len()), bytes);
    let mut rows = rows.into_iter();
    let mut start = 0;
    ends.into_iter()
        .map(|end| {
            let page = rows.by_ref().take(end - start).collect();
            start = end;
            page
        })
        .collect()
}

/// Where each page of these items ends, as `pages` splits their rows.
pub fn item_page_ends(items: &[Arc<store::Item>], bytes: usize) -> Vec<usize> {
    page_ends(items.iter().map(|item| serde_json::to_string(&item.saved).map_or(0, |text| text.len()) + item.owner.len()), bytes)
}

/// Where each page ends (one past its last row), for rows of these sizes: as many as fit in
/// `bytes`, and at least one a page. No rows: one empty page.
fn page_ends(sizes: impl IntoIterator<Item = usize>, bytes: usize) -> Vec<usize> {
    let (mut ends, mut size, mut count, mut total) = (Vec::new(), 0, 0, 0);
    for len in sizes {
        let len = len + 32;
        if size + len > bytes && count > 0 {
            ends.push(total);
            (size, count) = (0, 0);
        }
        size += len;
        count += 1;
        total += 1;
    }
    ends.push(total);
    ends
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_queue_goes_in_pages_of_whole_rows_as_many_as_fit() {
        let rows: Vec<_> = ["a", "b", "c"].map(|letter| row("usr_you", letter, 1, "Same length")).into();
        let one = rows[0].item.to_string().len() + "usr_you".len() + 32;
        let sizes = |rows: Vec<Row>, bytes| pages(rows, bytes).iter().map(Vec::len).collect::<Vec<_>>();
        assert_eq!(sizes(rows.clone(), one * 2), [2, 1]);
        assert_eq!(sizes(rows.clone(), 1), [1, 1, 1], "a row bigger than a page has one of its own");
        assert_eq!(sizes(Vec::new(), one), [0], "no rows: one empty page");
    }

    fn row(owner: &str, letter: &str, at: u64, title: &str) -> Row {
        let stamp = json!({"at":at,"by":{"user":true}});
        Row {
            owner: owner.into(),
            item: json!({"id":format!("wqi_{}", letter.repeat(20)),"title":title,"status":"todo",
                "created":stamp,"updated":stamp}),
        }
    }

    fn titles(rows: &[Row]) -> Vec<(String, String)> {
        let mut all: Vec<_> = rows
            .iter()
            .map(|row| (row.owner.clone(), row.item["title"].as_str().unwrap().to_owned()))
            .collect();
        all.sort();
        all
    }

    fn item_titles(items: &[Arc<store::Item>]) -> Vec<(String, String)> {
        let mut all: Vec<_> = items.iter().map(|item| (item.owner.clone(), item.title.clone())).collect();
        all.sort();
        all
    }

    /// The computers known to follow a count are read back with it. A count an earlier release saved
    /// names none, and is gone on from all the same.
    #[test]
    fn a_saved_count_names_the_computers_known_to_follow_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mark = MainMark { setup: "lab".into(), term: 3, seq: 7, ready: true };
        let rows = HashMap::from([("wqi_a".to_owned(), "digest".to_owned())]);
        write_counted(&store, &mark, rows.clone(), vec!["member".into()], None, || true).unwrap();
        assert_eq!(counted(&store, &mark), Some((rows.clone(), vec!["member".into()])));
        let mut saved: Value = serde_json::from_slice(&fs::read(counted_path(&store)).unwrap()).unwrap();
        saved.as_object_mut().unwrap().remove("known");
        fs::write(counted_path(&store), serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(counted(&store, &mark), Some((rows, Vec::new())));
        assert_eq!(counted(&store, &MainMark { seq: 8, ..mark }), None, "another position's");
    }

    /// A local edit refused while its items can't be written is told it wasn't made, so it never is:
    /// the next writer doesn't replay it from the journal.
    #[cfg(unix)]
    #[test]
    fn a_refused_local_edit_is_not_made_later_by_its_journal() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        migration::migrate(&store.root).unwrap();
        let lock = crate::queue::store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        assert!(migration::upgrade_storage_locked(&store.root).unwrap());
        let kept = row("usr_you", "a", 1, "Kept").item;
        save_local_owner(&store, "usr_you", &[], std::slice::from_ref(&kept)).unwrap();
        let folder = own_queues(&store);
        let owner = folder.join("usr_you.json");
        let saved = || storage::read_owner(&owner, "usr_you").unwrap().unwrap()["items"].clone();
        assert_eq!(saved(), json!([kept]));

        let mut edited = kept.clone();
        edited["title"] = "Edited".into();
        let added = row("usr_you", "b", 2, "Added").item;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::write(folder.join("probe"), b"").is_ok() {
            // (Permissions don't hold this account back: nothing to refuse.)
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
            return;
        }
        let refused = save_local_owner(&store, "usr_you", std::slice::from_ref(&kept), &[edited, added]);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(refused.is_err());
        assert!(!transition_path(&store).exists(), "the refused edit's journal is gone");
        drop(lock);

        let restarted = Store::new(home.path());
        recover_transition(&restarted).unwrap();
        assert_eq!(saved(), json!([kept]));
    }

    /// When what was written of a refused edit can't be put back either, its journal stays, and
    /// the edit is finished whole rather than left half made.
    #[cfg(unix)]
    #[test]
    fn a_refused_edit_that_cant_be_put_back_is_finished_whole_later() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        migration::migrate(&store.root).unwrap();
        let lock = crate::queue::store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        assert!(migration::upgrade_storage_locked(&store.root).unwrap());
        let kept = row("usr_you", "a", 1, "Kept").item;
        save_local_owner(&store, "usr_you", &[], std::slice::from_ref(&kept)).unwrap();
        let folder = own_queues(&store);
        let owner = folder.join("usr_you.json");
        let saved = || storage::read_owner(&owner, "usr_you").unwrap().unwrap()["items"].clone();

        let mut edited = kept.clone();
        edited["title"] = "Edited".into();
        let added = row("usr_you", "b", 2, "Added").item;
        let obstacle = folder.join(format!("usr_you~{}.json", hex::encode(added["id"].as_str().unwrap())));
        let save = || save_local_owner(&store, "usr_you", std::slice::from_ref(&kept), &[edited.clone(), added.clone()]);
        // In the way already: refused before anything's written.
        fs::create_dir_all(obstacle.join("in-the-way")).unwrap();
        assert!(save().is_err());
        assert!(!transition_path(&store).exists());
        fs::remove_dir_all(&obstacle).unwrap();
        drop(lock);
        assert_eq!(saved(), json!([kept]));

        let lock = crate::queue::store::QueueLock::take_by(&store.root, std::time::Duration::from_secs(3), std::panic::Location::caller()).unwrap();
        // ("a" is written first. From then on nothing in the folder can be: not "b", nor "a" as it was.)
        let allow = |folder: &Path, mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        let closed = folder.clone();
        storage::kill::once(&store.root, "replaced", 1, move || allow(&closed, 0o500));
        let result = save();
        allow(&folder, 0o700);
        if result.is_ok() {
            // (Permissions don't hold this account back: nothing to refuse.)
            return;
        }
        assert!(transition_path(&store).exists(), "the edit is kept to be finished");
        drop(lock);

        recover_transition(&Store::new(home.path())).unwrap();
        assert_eq!(saved(), json!([edited, added]));
    }

    #[test]
    fn an_interrupted_link_and_its_history_recover_together_across_owners() {
        let home = tempfile::tempdir().unwrap();
        let (store, lock) = per_item_store(home.path());
        let mut child = row("ses_worker", "a", 1, "Child");
        let mut parent = row("usr_you", "b", 1, "Parent");
        replace_own(&store, vec![child.clone(), parent.clone()]).unwrap();
        let before = store.committed_items().unwrap();
        let original = own_rows(&store).unwrap();
        child.item["relations"] = json!([{"item":parent.id(), "kind":"sub-of"}]);
        parent.item["events"] = json!([{"item":child.id(), "kind":"related", "relation":"parent-of", "at":2, "by":{"user":true}}]);
        let changes = [&child, &parent].map(|row| (row.id().unwrap().to_owned(), row.item.clone()));
        let batch = Replacements::prepare(&store, &before, changes.into()).unwrap();
        assert!(!transition_pending(&store).unwrap());
        assert_eq!(own_rows(&store).unwrap(), original);
        let stopped = std::sync::atomic::AtomicBool::new(false);
        storage::kill::at(&store.root, move |point| {
            if point == "replaced" && !stopped.swap(true, std::sync::atomic::Ordering::SeqCst) {
                panic!("interrupted after one rename");
            }
        });
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| batch.commit(&store)));
        assert!(cut.is_err());
        drop(lock);
        let restarted = Store::new(home.path());
        assert!(transition_pending(&restarted).unwrap());
        recover_transition(&restarted).unwrap();
        let rows = own_rows(&restarted).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.iter().find(|r| r.id() == child.id()).unwrap().item["relations"], child.item["relations"]);
        assert_eq!(rows.iter().find(|r| r.id() == parent.id()).unwrap().item["events"], parent.item["events"]);
        assert!(!transition_pending(&restarted).unwrap());
    }

    #[test]
    fn a_large_copy_delta_journals_and_writes_only_one_item_and_recovers() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mark = Mark { setup: "lab".into(), main: "main".into(), term: 2, seq: 1 };
        let rows: Vec<_> = (0..1200).map(|i| Row {
            owner: "usr_you".into(),
            item: json!({"id":format!("wqi_{i:020}"),"title":format!("Item {i}"),"body":"Work details. ".repeat(200),"updated":{"at":1}})
        }).collect();
        replace_marked(&store, mark.clone(), rows.clone()).unwrap();
        migration::migrate(&store.root).unwrap();
        let _lock = crate::queue::store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        assert!(migration::upgrade_storage_locked(&store.root).unwrap());
        let folder = copy_queues(&store);
        let stamps = || store::queue_files_checked(&folder).unwrap().into_iter()
            .map(|file| (file.clone(), disk::file_stamp(&file).unwrap().unwrap())).collect::<BTreeMap<_, _>>();
        let before = stamps();
        let mut edited = rows[0].clone();
        edited.item["title"] = "New title".into();
        let next = Mark { seq: 2, ..mark };
        let state = copy_folder(&store).join("state.json");
        fs::remove_file(&state).unwrap();
        fs::create_dir(&state).unwrap();
        assert!(apply_marked(&store, next.clone(), vec![edited.clone()], &[]).is_err());
        let journal = fs::metadata(transition_path(&store)).unwrap().len();
        assert!(journal < 5000, "copy delta journal must contain only the changed item: {journal}");
        let after = stamps();
        let written: Vec<_> = after.iter().filter(|(file, stamp)| before.get(*file) != Some(*stamp)).collect();
        assert_eq!(written.len(), 1);
        assert!(fs::metadata(written[0].0).unwrap().len() < 5000);
        // (Until it's finished, reads show what its journal makes of the copy.)
        let shown = store.copy_items().unwrap();
        assert_eq!((shown.len(), shown[0].title.as_str()), (1200, "New title"));
        fs::remove_dir(&state).unwrap();
        let restarted = Store::new(home.path());
        recover_transition(&restarted).unwrap();
        let mut expected = rows;
        expected[0] = edited;
        assert_eq!(copy_rows(&restarted).unwrap(), expected);
        assert_eq!(checked_mark(&restarted).unwrap(), Some(next));
        assert!(!transition_pending(&restarted).unwrap());
    }

    /// A computer's item files, as a large queue's are: about 3 KB each, spread over queues.
    fn large_queue(count: usize) -> Vec<Row> {
        (0..count).map(|i| Row {
            owner: if i % 3 == 0 { "usr_you".into() } else { format!("ses_lead{}", i % 40) },
            item: json!({"id":format!("wqi_{i:020}"),"title":format!("Item {i}"),"status":"todo",
                "body":"Work details. ".repeat(200),"updated":{"at":1}}),
        }).collect()
    }

    fn per_item_store(home: &Path) -> (Store, kuvo_store::locks::OwnedLock) {
        let store = Store::new(home);
        migration::migrate(&store.root).unwrap();
        let lock = crate::queue::store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        assert!(migration::upgrade_storage_locked(&store.root).unwrap());
        (store, lock)
    }

    /// How long a member's first copy of a large queue takes (#5567): run by hand with --ignored.
    #[test]
    #[ignore = "timing, run by hand"]
    fn time_a_first_copy() {
        for count in [344, 1200] {
            let home = tempfile::tempdir().unwrap();
            let (store, _lock) = per_item_store(home.path());
            let mark = Mark { setup: "lab".into(), main: "main".into(), term: 2, seq: 1 };
            let started = std::time::Instant::now();
            replace_marked(&store, mark, large_queue(count)).unwrap();
            eprintln!("first copy of {count} items: {:?}", started.elapsed());
            assert_eq!(copy_rows(&store).unwrap().len(), count);
            // A main's own queue moved over to a file per item (#5521), once.
            let home = tempfile::tempdir().unwrap();
            let store = Store::new(home.path());
            replace_own(&store, large_queue(count)).unwrap();
            migration::migrate(&store.root).unwrap();
            let _lock = crate::queue::store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
            let started = std::time::Instant::now();
            assert!(migration::upgrade_storage_locked(&store.root).unwrap());
            eprintln!("own queue of {count} items to item files: {:?}", started.elapsed());
            assert_eq!(own_rows(&store).unwrap().len(), count);
        }
    }

    /// The main's queue after a change of each kind: items edited, handed to another queue,
    /// taken out, and new ones in a queue the copy hasn't had.
    fn changed_queue(rows: &[Row]) -> (Vec<Row>, Vec<String>) {
        let mut changed = Vec::new();
        let mut gone = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let mut row = row.clone();
            match i % 40 {
                1 => row.item["title"] = format!("Edited {i}").into(),
                2 => row.owner = "grp_handed".into(),
                3 => { gone.push(row.id().unwrap().to_owned()); continue }
                _ => continue,
            }
            row.item["updated"] = json!({"at":2});
            changed.push(row);
        }
        changed.extend((0..30).map(|i| Row {
            owner: "ses_newqueue".into(),
            item: json!({"id":format!("wqi_new{i:017}"),"title":format!("New {i}"),"status":"todo","updated":{"at":2}}),
        }));
        (changed, gone)
    }

    /// The rows a copy holds once `changed` and `gone` are applied to `rows`.
    fn applied(rows: &[Row], changed: &[Row], gone: &[String]) -> Vec<Row> {
        let mut all: BTreeMap<String, Row> = rows.iter().map(|row| (row.id().unwrap().to_owned(), row.clone())).collect();
        for id in gone { all.remove(id); }
        for row in changed { all.insert(row.id().unwrap().to_owned(), row.clone()); }
        all.into_values().collect()
    }

    /// What a computer shows of `rows`: each ID once, with its queue and title.
    fn shown(items: &[Arc<store::Item>]) -> Vec<(String, String, String)> {
        let mut all: Vec<_> = items.iter().map(|item| (item.id.clone(), item.owner.clone(), item.title.clone())).collect();
        all.sort();
        all
    }

    fn expected(rows: &[Row]) -> Vec<(String, String, String)> {
        let mut all: Vec<_> = rows.iter()
            .map(|row| (row.id().unwrap().to_owned(), row.owner.clone(), row.item["title"].as_str().unwrap().to_owned()))
            .collect();
        all.sort();
        all
    }

    fn copy_mark(seq: u64) -> Mark {
        Mark { setup: "lab".into(), main: "main".into(), term: 2, seq }
    }

    /// A member's Work Queue reads answer while its copy is written, its first and an ordinary
    /// change alike (#5567): at each point of writing it, from this process (as the box's routes
    /// and agents' tools read) and from another reader of the same files, each read shows the
    /// whole new copy, never the old and new mixed, nor "still updating".
    #[test]
    fn reads_answer_with_the_whole_new_copy_at_every_point_of_writing_it() {
        let home = tempfile::tempdir().unwrap();
        let (store, _lock) = per_item_store(home.path());
        let first = large_queue(600);
        let (changed, gone) = changed_queue(&first);
        let second = applied(&first, &changed, &gone);
        let (reached, points) = std::sync::mpsc::channel::<String>();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Mutex::new(wait);
        let files = std::sync::atomic::AtomicUsize::new(0);
        storage::kill::at(&store.root, move |point| {
            // (Nothing's written yet: reads show the old copy.)
            if point == "planned" {
                return;
            }
            // (Every 50th file replaced, and every other point.)
            if point == "replaced" && files.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 50 != 0 {
                return;
            }
            reached.send(point.to_owned()).unwrap();
            wait.lock().unwrap().recv().unwrap();
        });
        for (rows, mark, want) in [(first.clone(), copy_mark(1), &first), (changed, copy_mark(2), &second)] {
            let (writer, gone) = (store.clone(), gone.clone());
            let (done, finished) = std::sync::mpsc::channel();
            let copying = std::thread::spawn(move || {
                let result = if mark.seq == 1 { replace_marked(&writer, mark, rows) } else { apply_marked(&writer, mark, rows, &gone) };
                done.send(()).unwrap();
                result
            });
            let mut seen = BTreeSet::new();
            loop {
                match points.recv_timeout(std::time::Duration::from_millis(20)) {
                    Ok(point) => {
                        assert!(transition_pending(&store).unwrap());
                        for reader in [&store, &Store::new(home.path())] {
                            let items = reader.items().unwrap_or_else(|error| panic!("a read at {point}: {error}"));
                            assert_eq!(shown(&items), expected(want), "a read at {point}");
                        }
                        seen.insert(point);
                        go.send(()).unwrap();
                    }
                    // (Done, or stopped by a panic: `join` says which.)
                    Err(_) if !matches!(finished.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) => break,
                    Err(_) if copying.is_finished() => break,
                    Err(_) => {}
                }
            }
            copying.join().unwrap().unwrap();
            assert_eq!(seen, BTreeSet::from(["journal", "headers", "replaced", "flushed", "patched", "marked"].map(String::from)));
            assert!(!transition_pending(&store).unwrap());
            assert_eq!(shown(&store.items().unwrap()), expected(want));
        }
    }

    /// A member joining a setup whose main has no items takes an empty copy, and the next copy
    /// (here, only an item taken out) finishes too: nothing is left pending to refuse writes.
    #[test]
    fn an_empty_first_copy_and_a_copy_of_only_removals_finish() {
        let home = tempfile::tempdir().unwrap();
        let (store, _lock) = per_item_store(home.path());
        replace_marked(&store, copy_mark(1), Vec::new()).unwrap();
        assert!(!transition_pending(&store).unwrap());
        apply_marked(&store, copy_mark(2), Vec::new(), &["wqi_00000000000000000001".into()]).unwrap();
        assert!(!transition_pending(&store).unwrap());
        assert_eq!(checked_mark(&store).unwrap(), Some(copy_mark(2)));
        assert!(store.items().unwrap().is_empty());
    }

    /// A process this test started, killed by its PID and waited for however the test ends.
    struct Killed(std::process::Child);

    impl Drop for Killed {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The copy run in a process a test kills (`a_copy_killed_at_any_point_recovers_whole`).
    #[test]
    #[ignore = "subprocess the copy crash scenario kills"]
    fn copy_child() {
        let home = PathBuf::from(std::env::var_os("KUVO_TEST_QUEUE_HOME").unwrap());
        let stop = std::env::var("KUVO_TEST_QUEUE_KILL").unwrap();
        let (point, nth) = stop.split_once('#').unwrap();
        let (point, nth) = (point.to_owned(), nth.parse::<usize>().unwrap());
        let store = Store::new(&home);
        let _lock = crate::queue::store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        recover_transition(&store).unwrap();
        let count = std::sync::atomic::AtomicUsize::new(0);
        storage::kill::at(&store.root, move |reached| {
            if reached == point && count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == nth {
                use std::io::Write;
                println!("\ncheckpoint");
                std::io::stdout().flush().unwrap();
                // (Paused till it's killed, or its test is gone and its input with it.)
                let _ = std::io::Read::read(&mut std::io::stdin(), &mut [0]);
                std::process::exit(1);
            }
        });
        let first = large_queue(600);
        if checked_mark(&store).unwrap().is_none() {
            replace_marked(&store, copy_mark(1), first).unwrap();
        } else {
            let (changed, gone) = changed_queue(&first);
            apply_marked(&store, copy_mark(2), changed, &gone).unwrap();
        }
        panic!("the copy finished before {stop}");
    }

    /// A copy killed at any point, first or ordinary, is the old copy or the new one after a
    /// restart, never a mix that loses or repeats an item (#836, #5521, #5567): the killed
    /// process's files are read as the new copy at once, and its journal finishes it whole.
    #[cfg(unix)]
    #[test]
    fn a_copy_killed_at_any_point_recovers_whole() {
        use std::io::BufRead;
        let first = large_queue(600);
        let (changed, gone) = changed_queue(&first);
        let second = applied(&first, &changed, &gone);
        // A first copy writes 41 queues' headers, then its 600 items in batches of 256; an ordinary
        // one 2 new queues' headers, its 60 items put, then its 30 taken out. Each point is just
        // after: the journal written, a header or item replaced, a batch flushed, all of them
        // done, the copy's mark written.
        let first_points = ["journal#1", "replaced#1", "flushed#1", "headers#1", "replaced#100", "flushed#2", "replaced#300", "patched#1", "marked#1"];
        let ordinary_points = ["journal#1", "replaced#1", "headers#1", "replaced#30", "flushed#2", "replaced#70", "flushed#3", "patched#1", "marked#1"];
        for (incremental, want, mark, points) in [(false, &first, copy_mark(1), first_points), (true, &second, copy_mark(2), ordinary_points)] {
            for point in points {
                let home = tempfile::tempdir().unwrap();
                let (store, lock) = per_item_store(home.path());
                if incremental {
                    replace_marked(&store, copy_mark(1), first.clone()).unwrap();
                }
                drop(lock);
                let mut child = Killed(std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "queue::copies::files::tests::copy_child", "--ignored", "--nocapture", "--test-threads=1"])
                    .env("KUVO_TEST_QUEUE_HOME", home.path())
                    .env("KUVO_TEST_QUEUE_KILL", point)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap());
                let lines = std::io::BufReader::new(child.0.stdout.take().unwrap()).lines();
                let (said, heard) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let paused = lines.map_while(Result::ok).any(|line| line == "checkpoint");
                    let _ = said.send(paused);
                });
                let case = format!("{} copy killed at {point}", if incremental { "an ordinary" } else { "a first" });
                let paused = heard.recv_timeout(std::time::Duration::from_secs(120)).unwrap_or(false);
                assert!(paused, "{case}: the copy never got there");
                // A read while it's paused there, then once it's killed.
                assert_eq!(shown(&Store::new(home.path()).items().unwrap()), expected(want), "{case}: read during the copy");
                drop(child);
                let restarted = Store::new(home.path());
                assert_eq!(shown(&restarted.items().unwrap()), expected(want), "{case}: read after the kill");
                let _lock = crate::queue::store::exclusive(&restarted.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
                recover_transition(&restarted).unwrap();
                assert!(!transition_pending(&restarted).unwrap(), "{case}");
                let mut rows = copy_rows(&restarted).unwrap();
                rows.sort_by(|a, b| a.id().cmp(&b.id()));
                assert_eq!(rows, *want, "{case}: the copy after its replay");
                assert_eq!(checked_mark(&restarted).unwrap(), Some(mark.clone()), "{case}");
                let files = store::queue_files_checked(&copy_queues(&restarted)).unwrap();
                // (A queue emptied keeps its header.)
                let owners = first.iter().chain(want.iter()).map(|row| &row.owner).collect::<BTreeSet<_>>().len();
                assert_eq!(files.len(), want.len() + owners, "{case}: one file per item and per queue, none left over");
                let drafts = disk::list_checked(&copy_queues(&restarted)).unwrap().into_iter().filter(|name| disk::is_write_draft(name)).count();
                assert_eq!(drafts, 0, "{case}: the killed copy's drafts are gone");
                assert_eq!(shown(&restarted.items().unwrap()), expected(want), "{case}: read after the replay");
            }
        }
    }

    #[test]
    fn a_change_from_the_main_replaces_its_item_even_in_another_queue() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        apply(&store, vec![row("usr_you", "a", 5, "First"), row("usr_you", "b", 5, "Second")], &[]).unwrap();
        apply(&store, vec![row("ses_other", "a", 1, "Handed")], &["wqi_".to_owned() + &"b".repeat(20)]).unwrap();
        assert_eq!(titles(&copy_rows(&store).unwrap()), [("ses_other".into(), "Handed".into())]);
        let items = store.copy_items().unwrap();
        assert!(items.iter().all(|item| item.on_main));
    }

    #[test]
    fn taking_over_keeps_each_items_latest_change_and_stepping_down_keeps_all_of_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        put(&own_queues(&store), vec![row("usr_you", "a", 9, "Own newer"), row("usr_you", "c", 1, "Own only")], &[], false).unwrap();
        apply(&store, vec![row("usr_you", "a", 3, "Copy older"), row("usr_you", "b", 4, "Copy only")], &[]).unwrap();
        write_mark(&store, &Mark { setup: "lab".into(), ..Default::default() }).unwrap();
        take_over(&store, &MainMark { setup: "lab".into(), term: 2, ready: true, ..Default::default() }, None).unwrap();
        merge_own(&store, vec![row("usr_you", "b", 8, "Caught up")]).unwrap();
        assert_eq!(
            titles(&own_rows(&store).unwrap()),
            [("usr_you".into(), "Caught up".into()), ("usr_you".into(), "Own newer".into()), ("usr_you".into(), "Own only".into())]
        );
        assert!(!copy_folder(&store).exists());
        let mark = Mark { setup: "set".into(), main: "key".into(), term: 2, seq: 7 };
        write_main(&store, &MainMark { setup: "set".into(), term: 2, seq: 7, ready: true }).unwrap();
        step_down(&store, mark.clone()).unwrap();
        assert!(own_rows(&store).unwrap().is_empty());
        assert_eq!(copy_rows(&store).unwrap().len(), 3);
        assert_eq!(read_mark(&store), Some(mark));
        assert_eq!(read_main(&store), None);
    }

    /// Another program's edit in place of a row's file, later than any other change of it.
    fn edit_offline(folder: &Path, row: &Row, title: &str) {
        let path = folder.join(storage::item_name(&row.owner, row.id().unwrap()));
        let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        file["items"][0]["title"] = title.into();
        file["items"][0]["updated"]["at"] = 9.into();
        fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
    }

    /// Where the whole queue changes hands, or a whole copy takes the place of another, an edit
    /// made outside that nothing has told of yet goes with it: whether it was made before the change
    /// was planned, or after (refused then, with nothing written, and planned again).
    #[test]
    fn an_offline_edit_is_kept_when_the_whole_queue_changes_hands() {
        type Act = fn(&Store) -> Result<(), Error>;
        let next = || MainMark { setup: "lab".into(), term: 3, seq: 0, ready: true };
        let kept = |rows: Vec<Row>| titles(&rows).iter().any(|(_, title)| title == "Offline");
        let take_over_queue: Act = |store| take_over(store, &MainMark { setup: "lab".into(), term: 3, seq: 0, ready: true }, None);
        let step_down_queue: Act = |store| step_down(store, Mark { term: 3, main: "other".into(), ..copy_mark(5) });
        let replace_copy: Act = |store| {
            replace_marked(store, Mark { term: 3, main: "other".into(), ..copy_mark(5) }, vec![row("usr_you", "a", 2, "The new main's")])
        };
        let cases = [("a takeover", take_over_queue, false), ("stepping down", step_down_queue, true), ("a whole copy", replace_copy, false)];
        for (what, act, main) in cases {
            for meanwhile in [false, true] {
                let case = format!("{what}, edited {}", if meanwhile { "once it's planned" } else { "before" });
                let home = tempfile::tempdir().unwrap();
                let (store, _lock) = per_item_store(home.path());
                let edited = row("usr_you", "a", 1, "Before");
                let rows = vec![edited.clone(), row("usr_you", "b", 1, "Another")];
                let folder = if main {
                    replace_own(&store, rows).unwrap();
                    write_main(&store, &MainMark { term: 2, seq: 5, ..next() }).unwrap();
                    own_queues(&store)
                } else {
                    replace_marked(&store, copy_mark(1), rows).unwrap();
                    copy_queues(&store)
                };
                assert!(!kept(copy_rows(&store).unwrap()) && !kept(own_rows(&store).unwrap()));
                let state = (checked_mark(&store).unwrap(), checked_main(&store).unwrap());
                if meanwhile {
                    let edited = edited.clone();
                    storage::kill::once(&store.root, "planned", 1, move || edit_offline(&folder, &edited, "Offline"));
                    let result = act(&store);
                    assert!(matches!(result, Err(Error::Busy)), "{case}: {result:?}");
                    assert!(!transition_pending(&store).unwrap(), "{case}");
                    assert_eq!((checked_mark(&store).unwrap(), checked_main(&store).unwrap()), state, "{case}: nothing changed hands");
                    assert!(kept(if main { own_rows(&store) } else { copy_rows(&store) }.unwrap()), "{case}");
                } else {
                    edit_offline(&folder, &edited, "Offline");
                }
                act(&store).unwrap();
                let rows = [own_rows(&store).unwrap(), copy_rows(&store).unwrap(), pending_merges(&store, "lab").unwrap()].concat();
                assert!(kept(rows), "{case}: the edit is kept");
            }
        }
    }

    /// What only this copy has is sent to a new main. A row taken out while the new main's copy was
    /// being taken isn't: the refused copy leaves nothing of it to send.
    #[test]
    fn a_refused_copy_leaves_nothing_to_send_to_the_new_main() {
        let home = tempfile::tempdir().unwrap();
        let (store, _lock) = per_item_store(home.path());
        let (gone, kept) = (row("usr_you", "a", 5, "Taken out"), row("usr_you", "b", 5, "Only here"));
        replace_marked(&store, copy_mark(1), vec![gone.clone(), kept]).unwrap();
        let file = copy_queues(&store).join(storage::item_name("usr_you", gone.id().unwrap()));
        storage::kill::once(&store.root, "planned", 1, move || fs::remove_file(&file).unwrap());
        let take = || replace_marked(&store, Mark { term: 3, main: "other".into(), ..copy_mark(5) }, vec![row("usr_you", "c", 1, "The new main's")]);
        let result = take();
        assert!(matches!(result, Err(Error::Busy)), "{result:?}");
        assert!(pending_merges(&store, "lab").unwrap().is_empty());
        take().unwrap();
        assert_eq!(titles(&pending_merges(&store, "lab").unwrap()), [("usr_you".into(), "Only here".into())]);
    }

    /// While an update can still go back, an owner's rows are in its own file, as is the highest
    /// number an older record says it gave out: writing the rows again keeps it, or the number is
    /// given to another item.
    #[test]
    fn writing_an_owners_rows_whole_keeps_the_rest_of_its_file() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        assert!(!migration::split(&store.root).unwrap());
        let file = own_queues(&store).join("usr_you.json");
        let items = [("a", 1), ("b", 5)].map(|(id, number)| {
            let mut item = row("usr_you", id, 1, "Before").item;
            item["number"] = number.into();
            item
        });
        disk::write_atomic(&file, &serde_json::to_vec(&json!({
            "formatVersion":1, "owner":"usr_you", "items":items, "number":70, "top":90, "later":{"kept":true},
        })).unwrap()).unwrap();
        let mut edited = items.clone();
        edited[0]["title"] = "Edited".into();
        // Edited, one of them removed, then the last.
        for (before, after) in [(&items[..], &edited[..]), (&edited[..], &edited[..1]), (&edited[..1], &[][..])] {
            save_local_owner(&store, "usr_you", before, after).unwrap();
            let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            assert_eq!(saved["items"], json!(after));
            assert_eq!((&saved["number"], &saved["top"], &saved["later"]), (&json!(70), &json!(90), &json!({"kept":true})));
            memory::look_again(&store.root);
            assert_eq!(memory::highest_number(home.path()).unwrap(), 90);
        }
        // One with nothing else to keep goes with its last row.
        let other = row("ses_other", "c", 1, "Alone").item;
        save_local_owner(&store, "ses_other", &[], std::slice::from_ref(&other)).unwrap();
        save_local_owner(&store, "ses_other", &[other], &[]).unwrap();
        assert!(!own_queues(&store).join("ses_other.json").exists());
    }

    #[test]
    fn step_down_does_not_retire_own_rows_before_the_copy_mark_commits() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        replace_own(&store, vec![row("usr_you", "a", 1, "Confirmed")]).unwrap();
        let mark = Mark { setup: "lab".into(), main: "other".into(), term: 1, seq: 2 };
        write_main(&store, &MainMark { setup: "lab".into(), term: 1, seq: 2, ready: true }).unwrap();
        let blocked = copy_folder(&store).join("state.json");
        fs::create_dir_all(&blocked).unwrap();
        assert!(step_down(&store, mark.clone()).is_err());
        assert_eq!(own_rows(&store).unwrap().len(), 1, "the former main still owes its rows");
        assert!(read_main(&store).is_some());
        assert!(transition_pending(&store).unwrap());
        // (No partly rewritten queue is shown: until it's finished, what its journal makes of it.)
        assert_eq!(item_titles(&store.items().unwrap()), [("usr_you".into(), "Confirmed".into())]);
        fs::remove_dir(&blocked).unwrap();
        let store = Store::new(home.path());
        recover_transition(&store).unwrap();
        assert!(!transition_pending(&store).unwrap());
        assert_eq!(titles(&copy_rows(&store).unwrap()), [("usr_you".into(), "Confirmed".into())]);
        assert_eq!(read_mark(&store), Some(mark));
        assert!(read_main(&store).is_none());
        assert!(own_rows(&store).unwrap().is_empty());
    }

    #[test]
    fn takeover_rolls_forward_the_saved_whole_after_a_partial_copy() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let old = row("usr_you", "a", 1, "Before");
        let new = row("ses_other", "a", 2, "After");
        let another = row("usr_you", "b", 1, "Another");
        replace_own(&store, vec![old.clone(), another.clone()]).unwrap();
        replace(&store, vec![new.clone()]).unwrap();
        write_mark(&store, &Mark { setup: "lab".into(), ..Default::default() }).unwrap();
        migration::migrate(&store.root).unwrap();
        let _lock = store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        migration::upgrade_storage_locked(&store.root).unwrap();
        disk::write_atomic(&transition_path(&store), &serde_json::to_vec(&Transition::TakeOver {
            main: MainMark { setup: "lab".into(), term: 2, ready: true, ..Default::default() },
            rows: vec![new.clone(), another.clone()], moved: false, aside: None,
        }).unwrap()).unwrap();
        // The old owner was rewritten and the new header reached disk,
        // but the new item hadn't. The transition must finish on replay.
        replace_at(&own_queues(&store), vec![another]).unwrap();
        disk::write_atomic(&own_queues(&store).join("ses_other.json"), br#"{"formatVersion":2,"owner":"ses_other"}"#).unwrap();
        assert_eq!(item_titles(&store.items().unwrap()), [("ses_other".into(), "After".into()), ("usr_you".into(), "Another".into())]);
        let store = Store::new(home.path());
        recover_transition(&store).unwrap();
        recover_transition(&store).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("ses_other".into(), "After".into()), ("usr_you".into(), "Another".into())]);
        assert!(!copy_folder(&store).exists());
        assert!(!transition_pending(&store).unwrap());
    }

    fn deliver(catching: &mut super::super::CatchUp, key: [u8; 32], at: (u64, u64), rows: Vec<Row>) {
        let (copy, digest) = Replica::new(at, rows).unwrap().identified().unwrap();
        catching.receive(key, copy, digest);
    }

    #[test]
    fn an_edit_keeps_another_writers_confirmed_title_after_equal_count_takeover() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let next = Store::new(a.path());
        let peer = Store::new(b.path());
        let old = Mark { setup: "lab".into(), main: "lost".into(), term: 1, seq: 7 };
        let stale = row("usr_you", "a", 8, "Stale");
        let confirmed = row("usr_you", "a", 9, "Confirmed");
        replace_marked(&next, old.clone(), vec![stale]).unwrap();
        replace_marked(&peer, old, vec![confirmed]).unwrap();
        let own = super::super::Copies::held_position(&next, "lab");
        let other = super::super::Copies::held_position(&peer, "lab");
        assert_eq!(own, other);
        let key = [2; 32];
        let mut catching = super::super::CatchUp::new("lab", 2, [key].into_iter());
        catching.answers.insert(key, other);
        if let Some(giver) = catching.next_giver(own) {
            deliver(&mut catching, giver, other, copy_rows(&peer).unwrap());
        }
        assert_eq!(catching.next_giver(own), None);
        let given = catching.given.map(std::sync::Arc::unwrap_or_clone);
        take_over(&next, &MainMark { setup: "lab".into(), term: 2, seq: 0, ready: true }, given).unwrap();
        // The next main accepts an unrelated priority edit before its first whole copy arrives.
        let mut edit = own_rows(&next).unwrap();
        edit[0].item["updated"]["at"] = json!(10);
        edit[0].item["priority"] = json!("high");
        replace_own(&next, edit).unwrap();
        let whole = own_rows(&next).unwrap();
        let later = newer_than(copy_rows(&peer).unwrap(), &whole);
        keep_merges(&peer, "lab", later).unwrap();
        replace_marked(&peer, Mark { setup: "lab".into(), main: "new".into(), term: 2, seq: 2 }, whole).unwrap();
        merge_own(&next, pending_merges(&peer, "lab").unwrap()).unwrap();
        assert_eq!(own_rows(&next).unwrap()[0].item["title"], "Confirmed");
    }

    #[test]
    fn a_failed_takeover_reuses_the_complete_copy_after_disk_repair() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let key = [2; 32];
        let mut catching = super::super::CatchUp::new("lab", 2, [key].into_iter());
        catching.answers.insert(key, (1, 7));
        assert_eq!(catching.next_giver((1, 6)), Some(key));
        deliver(&mut catching, key, (1, 7), vec![row("usr_you", "a", 9, "Confirmed")]);
        let now = tokio::time::Instant::now();
        let mark = MainMark { setup: "lab".into(), term: 2, seq: 0, ready: true };
        let moved = crate::queue::items::moved_path(&store);
        disk::write_atomic(&moved, b"not json").unwrap();
        let mut attempt = |at| -> Result<_, std::time::Duration> {
            let input = catching.begin_takeover(at)?;
            Ok(take_over(&store, &mark, input.as_deref().cloned()))
        };
        let seconds = std::time::Duration::from_secs;
        assert!(attempt(now).unwrap().is_err());
        assert_eq!(attempt(now).unwrap_err(), seconds(5));
        assert!(attempt(now + seconds(5)).unwrap().is_err());
        assert_eq!(attempt(now + seconds(5)).unwrap_err(), seconds(10));
        disk::remove_file_synced(&moved).unwrap();
        attempt(now + seconds(15)).unwrap().unwrap();
        assert_eq!(catching.requested.len(), 1);
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "Confirmed".into())]);
    }

    #[test]
    fn a_local_match_avoids_delivery_but_pending_edits_and_older_peers_still_count() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mark = Mark { setup: "lab".into(), main: "lost".into(), term: 1, seq: 7 };
        let at = mark.position();
        let a = row("usr_you", "a", 8, "First");
        let b = row("usr_you", "b", 9, "Second");
        replace_marked(&store, mark, vec![b.clone(), a.clone()]).unwrap();
        let mut catching = super::super::CatchUp::new("lab", 2, [[1; 32], [2; 32], [3; 32]].into_iter());
        let (_, same) = Replica::new(at, vec![a, b]).unwrap().identified().unwrap();
        for key in [[1; 32], [2; 32]] {
            catching.answer(key, at, Some(&kuvo_wire::keys::encode(&same)));
        }
        let (copy, local) = Replica::held(&store, "lab").unwrap().identified().unwrap();
        let giver = catching.next_giver(at).unwrap();
        assert!(catching.use_local(giver, copy, local));
        assert_eq!(catching.next_giver(at), None);

        keep_merges(&store, "lab", vec![row("usr_you", "a", 10, "Confirmed")]).unwrap();
        let (changed, other) = Replica::held(&store, "lab").unwrap().identified().unwrap();
        assert_ne!(same, other);
        catching.answer([2; 32], at, Some(&kuvo_wire::keys::encode(&other)));
        assert_eq!(catching.next_giver(at), Some([2; 32]));
        catching.receive([2; 32], changed, other);
        catching.answer([3; 32], at, None);
        assert_eq!(catching.next_giver(at), Some([3; 32]));
    }

    #[test]
    fn a_silent_or_changed_giver_does_not_cover_a_matching_peer() {
        let at = (2, 7);
        let mut catching = super::super::CatchUp::new("lab", 3, [[1; 32], [2; 32], [3; 32]].into_iter());
        let (_, digest) = Replica::new(at, vec![row("usr_you", "a", 9, "Promised")]).unwrap().identified().unwrap();
        for key in [[1; 32], [2; 32], [3; 32]] {
            catching.answer(key, at, Some(&kuvo_wire::keys::encode(&digest)));
        }
        assert_eq!(catching.next_giver((1, 9)), Some([1; 32]));
        catching.giver = None; // timed out without delivering
        assert_eq!(catching.next_giver((1, 9)), Some([2; 32]));
        deliver(&mut catching, [2; 32], at, vec![row("usr_you", "a", 9, "Different")]);
        assert_eq!(catching.next_giver((1, 9)), Some([3; 32]));
    }

    #[test]
    fn identical_tied_peers_need_only_one_complete_delivery() {
        let mut catching = super::super::CatchUp::new("lab", 3, [[1; 32], [2; 32], [3; 32]].into_iter());
        let at = (2, 7);
        let rows = vec![row("usr_you", "a", 3, "First"), row("usr_you", "b", 1, "Old")];
        let digest = kuvo_wire::keys::encode(&Replica::new(at, rows.clone()).unwrap().identified().unwrap().1);
        catching.answer([1; 32], at, Some(&digest));
        catching.answer([2; 32], at, Some(&digest));
        catching.answer([3; 32], at, None);
        assert_eq!(catching.next_giver((1, 9)), Some([1; 32]));
        deliver(&mut catching, [1; 32], at, rows);
        assert_eq!(catching.next_giver((1, 9)), Some([3; 32]));
    }

    #[test]
    fn every_peer_tied_for_furthest_contributes_its_latest_items() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mut catching = super::super::CatchUp::new("lab", 3, [[1; 32], [2; 32], [3; 32]].into_iter());
        let at = (2, 7);
        catching.answers.extend([([1; 32], at), ([2; 32], at), ([3; 32], (2, 6))]);
        while let Some(giver) = catching.next_giver((1, 9)) {
            let rows = match giver[0] {
                1 => vec![row("usr_you", "a", 3, "First"), row("usr_you", "b", 1, "Old")],
                2 => vec![row("usr_you", "a", 1, "Old"), row("usr_you", "b", 4, "Second")],
                _ => panic!("an older copy could bring back deleted items"),
            };
            deliver(&mut catching, giver, at, rows);
        }
        take_over(&store, &MainMark { setup: "lab".into(), term: 3, seq: 0, ready: true }, catching.given.map(std::sync::Arc::unwrap_or_clone)).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "First".into()), ("usr_you".into(), "Second".into())]);
    }

    #[test]
    fn a_confirmed_later_row_is_held_until_the_new_main_copies_it_back() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let later = row("usr_you", "a", 9, "Confirmed later");
        let mark = Mark { setup: "lab".into(), main: "new".into(), term: 2, seq: 1 };
        replace(&store, vec![later.clone()]).unwrap();
        write_mark(&store, &Mark { setup: "lab".into(), main: "old".into(), term: 1, seq: 10 }).unwrap();
        keep_merges(&store, "lab", vec![later.clone()]).unwrap();
        replace_marked(&store, mark.clone(), vec![row("usr_you", "a", 1, "Older")]).unwrap();
        // A former main can crash, or the copyMerge mail can be lost entirely.
        let store = Store::new(home.path());
        assert_eq!(pending_merges(&store, "lab").unwrap(), [later.clone()]);
        assert_eq!(store.copy_items().unwrap()[0].title, "Confirmed later");
        apply_marked(&store, Mark { seq: 2, ..mark }, vec![later], &[]).unwrap();
        assert!(pending_merges(&store, "lab").unwrap().is_empty());
        assert_eq!(store.copy_items().unwrap()[0].title, "Confirmed later");
    }

    #[test]
    fn a_copy_delta_crossing_owners_is_replayed_before_its_position_is_held() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mark = Mark { setup: "lab".into(), main: "new".into(), term: 2, seq: 1 };
        let old = row("usr_you", "a", 1, "Before");
        let moved = row("ses_other", "a", 2, "After");
        replace_marked(&store, mark.clone(), vec![old]).unwrap();
        migration::migrate(&store.root).unwrap();
        let _lock = store::exclusive(&store.root.join(".lock"), std::time::Duration::from_secs(3)).unwrap();
        migration::upgrade_storage_locked(&store.root).unwrap();
        let blocked = copy_folder(&store).join("state.json");
        fs::remove_file(&blocked).unwrap();
        fs::create_dir(&blocked).unwrap();
        let next = Mark { seq: 2, ..mark };
        assert!(apply_marked(&store, next.clone(), vec![moved.clone()], &[]).is_err());
        assert_eq!(item_titles(&store.items().unwrap()), [("ses_other".into(), "After".into())], "the item once, where it's moved");
        fs::remove_dir(&blocked).unwrap();
        let store = Store::new(home.path());
        recover_transition(&store).unwrap();
        assert_eq!(copy_rows(&store).unwrap(), [moved.clone()]);
        assert_eq!(checked_mark(&store).unwrap(), Some(next));
        assert!(!transition_pending(&store).unwrap());

        let extra = row("usr_you", "b", 3, "Second");
        let next = Mark { setup: "lab".into(), main: "new".into(), term: 2, seq: 3 };
        replace_marked(&store, next.clone(), vec![moved.clone(), extra.clone()]).unwrap();
        apply_marked(&store, Mark { seq: 4, ..next }, vec![], &[extra.id().unwrap().into()]).unwrap();
        assert_eq!(copy_rows(&store).unwrap(), [moved]);
        assert_eq!(checked_mark(&store).unwrap().unwrap().seq, 4);
    }

    #[test]
    fn a_delayed_merge_cannot_recreate_a_permanently_deleted_item() {
        let home = tempfile::tempdir().unwrap();
        let main = Store::new(home.path());
        let other_home = tempfile::tempdir().unwrap();
        let member = Store::new(other_home.path());
        let old = row("usr_you", "a", 1, "Gone");
        let id = old.id().unwrap();
        let fence = main.root.parent().unwrap().join("owned-data/edit-deletions")
            .join(format!("{}.json", kuvo_wire::keys::encode(&kuvo_wire::json::digest(&json!([id])))));
        disk::write_atomic(&fence, &serde_json::to_vec(&json!({"formatVersion":1,"id":id,"queue":"usr_you","at":2})).unwrap()).unwrap();
        keep_merges(&member, "lab", vec![old.clone()]).unwrap();
        let retired = merge_own(&main, vec![old]).unwrap();
        assert_eq!(retired.len(), 1);
        assert!(own_rows(&main).unwrap().is_empty());
        retire_merges(&member, "lab", &retired).unwrap();
        assert!(pending_merges(&member, "lab").unwrap().is_empty());
    }

    #[test]
    fn an_unreadable_moved_marker_does_not_retire_a_copy_or_unhide_old_rows() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        replace_own(&store, vec![row("usr_you", "a", 1, "Already transferred")]).unwrap();
        replace(&store, vec![row("usr_you", "b", 2, "Confirmed copy")]).unwrap();
        write_mark(&store, &Mark { setup: "lab".into(), ..Default::default() }).unwrap();
        let moved = crate::queue::items::moved_path(&store);
        disk::write_atomic(&moved, b"not json").unwrap();
        assert!(take_over(&store, &MainMark { setup: "lab".into(), term: 2, ready: true, ..Default::default() }, None).is_err());
        assert_eq!(fs::read(moved).unwrap(), b"not json");
        assert_eq!(copy_rows(&store).unwrap().len(), 1);
    }

    #[test]
    fn a_released_computer_does_not_take_its_old_setups_copy() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        replace_own(&store, vec![row("usr_you", "a", 1, "Own")]).unwrap();
        replace(&store, vec![row("usr_you", "b", 1, "Old main")]).unwrap();
        write_mark(&store, &Mark { setup: "old".into(), ..Default::default() }).unwrap();
        take_over(&store, &MainMark { setup: "new".into(), term: 2, ready: true, ..Default::default() }, None).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "Own".into())]);
        assert!(!copy_folder(&store).exists());
    }

    #[test]
    fn a_copy_given_takes_the_place_of_an_older_one_and_only_later_changes_are_given_back() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        apply(&store, vec![row("usr_you", "a", 1, "Dropped by the main since")], &[]).unwrap();
        take_over(&store, &MainMark { setup: "lab".into(), term: 2, ready: true, ..Default::default() }, Some(Replica::new((1, 7), vec![row("usr_you", "b", 2, "Given")]).unwrap())).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "Given".into())]);
        let mine = vec![row("usr_you", "a", 5, "Changed later here"), row("usr_you", "b", 1, "Older here"), row("usr_you", "c", 1, "Only here")];
        let theirs = vec![row("usr_you", "a", 4, "Main's"), row("usr_you", "b", 3, "Main's newer")];
        assert_eq!(titles(&newer_than(mine, &theirs)), [("usr_you".into(), "Changed later here".into()), ("usr_you".into(), "Only here".into())]);
    }
}
