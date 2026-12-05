//! What the copies keep on disk: the main's count of its changes (`main.json`), a member's read
//! copy of the main's items (`copy/queues/<owner>.json`, in the queue files' own format) and how
//! far it goes (`copy/state.json`).

use crate::queue::{store::{self, Error, Store}, storage::{self, OwnerPatch}, migration};
use kuvo_store::{files as disk, format::{Fields, ObjectFormat}};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    path::{Path, PathBuf},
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
}

fn counted_path(store: &Store) -> PathBuf {
    store.root.join("main-counted.json")
}

pub fn counted_digests(store: &Store, mark: &MainMark) -> Option<HashMap<String, String>> {
    let counted: Counted = read_state(&counted_path(store)).ok().flatten()?;
    (counted.position == *mark).then_some(counted.rows)
}

pub fn write_counted(store: &Store, mark: &MainMark, rows: HashMap<String, String>) -> Result<(), Error> {
    write_state(&counted_path(store), &Counted { position: mark.clone(), rows })?;
    write_main(store, mark)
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

/// Writes the queues named in `changed` (an empty one is removed).
fn save(
    folder: &Path,
    queues: &BTreeMap<String, Vec<Value>>,
    changed: &BTreeSet<String>,
) -> Result<(), Error> {
    fs::create_dir_all(folder)?;
    for owner in changed {
        let path = folder.join(format!("{owner}.json"));
        let items = queues.get(owner).cloned().unwrap_or_default();
        let root = if folder.parent().unwrap().file_name().is_some_and(|name| name == "copy") {
            folder.parent().unwrap().parent().unwrap()
        } else {
            folder.parent().unwrap()
        };
        storage::save_owner(&path, owner, Fields::from_iter([
            ("owner".into(), owner.clone().into()),
            ("items".into(), items.into()),
        ]), migration::split(root)?)?;
    }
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

/// This computer's own items as last read (the store keeps them till a file changes).
pub fn kept_rows(store: &Store) -> Result<Vec<Row>, Error> {
    Ok(store
        .shared_items()?
        .iter()
        .map(|item| Row { owner: item.owner.clone(), item: Value::Object(item.saved.clone()) })
        .collect())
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
    let changes = put_plan(folder, rows, gone, newer)?;
    let changed = changes.keys().cloned().collect();
    save(folder, &changes, &changed)
}

type Changes = BTreeMap<String, Vec<Value>>;
type Patches = BTreeMap<String, OwnerPatch>;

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

fn save_patches(folder: &Path, patches: Patches) -> Result<(), Error> {
    // Validate the complete journal before changing any row.
    for (owner, patch) in &patches {
        if !store::owner_id(owner) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid Work Queue owner").into());
        }
        patch.validate()?;
    }
    for (owner, patch) in &patches {
        storage::apply_patch(folder, owner, patch)?;
    }
    Ok(())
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
        Some(items.remove(index))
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
    let changes = replace_plan(folder, rows)?;
    let changed = changes.keys().cloned().collect();
    save(folder, &changes, &changed)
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
    let changes = put_plan(&copy_queues(store), rows, gone, false)?;
    commit_copy(store, mark, changes, gone.to_vec())
}

pub fn replace_marked(store: &Store, mark: Mark, rows: Vec<Row>) -> Result<(), Error> {
    validate_rows(&rows)?;
    let changes = replace_plan(&copy_queues(store), rows)?;
    commit_copy(store, mark, changes, Vec::new())
}

fn commit_copy(store: &Store, mark: Mark, changes: Changes, gone: Vec<String>) -> Result<(), Error> {
    if migration::split(&store.root)? {
        begin_transition(store, &Transition::CopyItems { mark, patches: patches(&copy_queues(store), changes)?, gone })
    } else {
        begin_transition(store, &Transition::Copy { mark, changes, gone })
    }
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

fn transition_path(store: &Store) -> PathBuf {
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

fn begin_transition(store: &Store, transition: &Transition) -> Result<(), Error> {
    let bytes = serde_json::to_vec(transition).map_err(io::Error::other)?;
    disk::write_atomic(&transition_path(store), &bytes)?;
    recover_transition(store)
}

/// Called under the writer lock, before the caller reads or changes either
/// authority. Both legacy owner journals and per-item journals can be replayed.
pub fn recover_transition(store: &Store) -> Result<(), Error> {
    let path = transition_path(store);
    let Some(bytes) = disk::read(&path)? else { return Ok(()) };
    let _transition = store.transition_guard();
    disk::sync_file_through(&path, &store.root)?;
    store::wrote();
    let transition: Transition = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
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
            save_changes(&copy_queues(store), changes)?;
            write_mark(store, &mark)?;
            settle_merges(store, &mark.setup, &gone)?;
        }
        Transition::OwnChanges { changes } => save_changes(&own_queues(store), changes)?,
        Transition::CopyItems { mark, patches, gone } => {
            save_patches(&copy_queues(store), patches)?;
            write_mark(store, &mark)?;
            settle_merges(store, &mark.setup, &gone)?;
        }
        Transition::OwnItems { patches } => save_patches(&own_queues(store), patches)?,
    }
    disk::remove_file_synced(&path)?;
    store::wrote();
    Ok(())
}

/// A computer taking over as main: the furthest copy it caught up from another computer (or, with
/// none further, its own copy), merged into its own queue, each item as it changed last. Its copy
/// is then gone. (A copy given takes the place of its own older one: an item the main dropped since
/// isn't brought back from it.)
pub fn take_over(store: &Store, main: &MainMark, given: Option<Vec<Row>>) -> Result<(), Error> {
    recover_transition(store)?;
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
        let mut at = jiff::Timestamp::now().as_millisecond();
        loop {
            let name = format!("moved-{at}");
            match fs::symlink_metadata(store.root.join("aside").join(&name)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => break Some(name),
                Ok(_) => at += 1,
                Err(error) => return Err(error.into()),
            }
        }
    } else { None };
    let base = match given {
        Some(rows) => { validate_rows(&rows)?; rows },
        None if kept.is_some_and(|mark| mark.setup == main.setup) => copy_rows(store)?,
        None => Vec::new(),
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
    begin_transition(store, &Transition::TakeOver { main: main.clone(), rows, moved: moved.is_some(), aside })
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

fn save_changes(folder: &Path, changes: Changes) -> Result<(), Error> {
    if changes.keys().any(|owner| !store::owner_id(owner)) ||
        changes.values().flatten().any(|item| !item["id"].as_str().is_some_and(store::item_id) || !item["title"].is_string()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid saved Work Queue changes").into());
    }
    let changed = changes.keys().cloned().collect();
    save(folder, &changes, &changed)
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
        store::wrote();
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

/// Local multi-item edits keep their atomic recovery fence, without journaling
/// the other items in the owner's queue.
pub(in crate::queue) fn save_local_owner(store: &Store, owner: &str, before: &[Value], after: &[Value]) -> Result<(), Error> {
    let patch = OwnerPatch::between(before, after)?;
    if patch.empty() { return Ok(()); }
    begin_transition(store, &Transition::OwnItems { patches: BTreeMap::from([(owner.into(), patch)]) })
        .inspect_err(|_| {
            // An edit refused here is told it wasn't made: it mustn't be made later by replaying its
            // journal. What of it was written is put back; when even that can't be done, the
            // journal stays, so the edit is finished whole rather than left half made.
            if let Err(error) = undo_local_owner(store, owner, before) {
                eprintln!("Work Queue: a refused edit of {owner}'s queue will be finished later ({error}).");
            }
        })
}

fn undo_local_owner(store: &Store, owner: &str, before: &[Value]) -> Result<(), Error> {
    let folder = own_queues(store);
    let now = storage::read_owner(&folder.join(format!("{owner}.json")), owner)?
        .map(|fields| store::array(fields.get("items")).to_vec())
        .unwrap_or_default();
    let undo = OwnerPatch::between(&now, before)?;
    if !undo.empty() {
        storage::apply_patch(&folder, owner, &undo)?;
    }
    disk::remove_file_synced(&transition_path(store))?;
    store::wrote();
    Ok(())
}

/// Rows put into this computer's own queue as given, in place of the same items (moved to the
/// queue a row names, where that changed).
pub fn replace_own(store: &Store, rows: Vec<Row>) -> Result<(), Error> {
    let changes = put_plan(&own_queues(store), rows, &[], false)?;
    if migration::split(&store.root)? {
        begin_transition(store, &Transition::OwnItems { patches: patches(&own_queues(store), changes)? })
    } else {
        save_changes(&own_queues(store), changes)
    }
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
        let changes = put_plan(&own_queues(store), live, &[], true)?;
        if migration::split(&store.root)? {
            begin_transition(store, &Transition::OwnItems { patches: patches(&own_queues(store), changes)? })?;
        } else {
            begin_transition(store, &Transition::OwnChanges { changes })?;
        }
    }
    Ok(retired)
}

/// A main that's no longer the main: its queue becomes its read copy (merged with any copy it has),
/// to be brought up to date by the new main.
pub fn step_down(store: &Store, mark: Mark) -> Result<(), Error> {
    recover_transition(store)?;
    let rows = merged_rows(copy_rows(store)?, own_rows(store)?);
    begin_transition(store, &Transition::StepDown { mark, rows })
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
    disk::remove_tree_synced(&retired)?;
    store::wrote();
    Ok(())
}

/// Rows in pages of about `bytes` each, for mail.
pub fn pages(rows: Vec<Row>, bytes: usize) -> Vec<Vec<Row>> {
    let mut pages = vec![Vec::new()];
    let mut size = 0;
    for row in rows {
        let len = row.item.to_string().len() + row.owner.len() + 32;
        if size + len > bytes && !pages.last().is_some_and(Vec::is_empty) {
            pages.push(Vec::new());
            size = 0;
        }
        size += len;
        pages.last_mut().expect("a page").push(row);
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::*;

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
    #[test]
    fn a_refused_edit_that_cant_be_put_back_is_finished_whole_later() {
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
        // ("a" is written first; "b"'s file can't be, and while it's in the way nothing can be read.)
        let obstacle = folder.join(format!("usr_you~{}.json", hex::encode(added["id"].as_str().unwrap())));
        fs::create_dir_all(obstacle.join("in-the-way")).unwrap();
        assert!(save_local_owner(&store, "usr_you", std::slice::from_ref(&kept), &[edited.clone(), added.clone()]).is_err());
        assert!(transition_path(&store).exists(), "the edit is kept to be finished");
        drop(lock);

        fs::remove_dir_all(&obstacle).unwrap();
        recover_transition(&Store::new(home.path())).unwrap();
        assert_eq!(saved(), json!([edited, added]));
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
        assert!(store.copy_items().is_err());
        fs::remove_dir(&state).unwrap();
        let restarted = Store::new(home.path());
        recover_transition(&restarted).unwrap();
        let mut expected = rows;
        expected[0] = edited;
        assert_eq!(copy_rows(&restarted).unwrap(), expected);
        assert_eq!(checked_mark(&restarted).unwrap(), Some(next));
        assert!(!transition_pending(&restarted).unwrap());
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
        assert!(store.items().is_err(), "no partially rewritten authority is shown");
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
        assert!(store.items().is_err());
        let store = Store::new(home.path());
        recover_transition(&store).unwrap();
        recover_transition(&store).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("ses_other".into(), "After".into()), ("usr_you".into(), "Another".into())]);
        assert!(!copy_folder(&store).exists());
        assert!(!transition_pending(&store).unwrap());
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
        assert!(store.items().is_err());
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
        take_over(&store, &MainMark { setup: "lab".into(), term: 2, ready: true, ..Default::default() }, Some(vec![row("usr_you", "b", 2, "Given")])).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "Given".into())]);
        let mine = vec![row("usr_you", "a", 5, "Changed later here"), row("usr_you", "b", 1, "Older here"), row("usr_you", "c", 1, "Only here")];
        let theirs = vec![row("usr_you", "a", 4, "Main's"), row("usr_you", "b", 3, "Main's newer")];
        assert_eq!(titles(&newer_than(mine, &theirs)), [("usr_you".into(), "Changed later here".into()), ("usr_you".into(), "Only here".into())]);
    }
}
