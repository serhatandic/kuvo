//! What the copies keep on disk: the main's count of its changes (`main.json`), a member's read
//! copy of the main's items (`copy/queues/<owner>.json`, in the queue files' own format) and how
//! far it goes (`copy/state.json`).

use crate::queue::store::{self, Error, QUEUE, Store, queue_files, queue_files_checked};
use kuvo_store::format::{Fields, ObjectFormat};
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

fn read_state<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let fields = store::read(path, STATE).ok()??;
    serde_json::from_value(Value::Object(fields)).ok()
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
    read_state(&copy_folder(store).join("state.json"))
}

pub fn write_mark(store: &Store, mark: &Mark) -> Result<(), Error> {
    write_state(&copy_folder(store).join("state.json"), mark)
}

pub fn read_main(store: &Store) -> Option<MainMark> {
    read_state(&store.root.join("main.json"))
}

pub fn write_main(store: &Store, mark: &MainMark) -> Result<(), Error> {
    write_state(&store.root.join("main.json"), mark)
}

pub fn remove_main(store: &Store) -> Result<(), Error> {
    match fs::remove_file(store.root.join("main.json")) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Every item in a folder of queue files, as saved.
fn load(folder: &Path) -> Result<BTreeMap<String, Vec<Value>>, Error> {
    let mut queues = BTreeMap::new();
    for file in queue_files_checked(folder)? {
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
        match queues.get(owner).filter(|items| !items.is_empty()) {
            Some(items) => store::write(
                &path,
                QUEUE,
                Fields::from_iter([
                    ("owner".into(), owner.clone().into()),
                    ("items".into(), items.clone().into()),
                ]),
            )?,
            None => match fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
                _ => store::wrote(),
            },
        }
    }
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
fn put(folder: &Path, rows: Vec<Row>, gone: &[String], newer: bool) -> Result<(), Error> {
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
    save(folder, &queues, &changed)
}

/// The main's change, kept in the copy.
pub fn apply(store: &Store, rows: Vec<Row>, gone: &[String]) -> Result<(), Error> {
    put(&copy_queues(store), rows, gone, false)
}

/// The main's whole queue, in place of the copy.
pub fn replace(store: &Store, rows: Vec<Row>) -> Result<(), Error> {
    let folder = copy_queues(store);
    let before: BTreeSet<String> = load(&folder)?.into_keys().collect();
    let mut queues: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut ids = std::collections::HashSet::new();
    for row in rows {
        if store::owner_id(&row.owner) && row.id().is_some_and(|id| ids.insert(id.to_owned())) {
            queues.entry(row.owner).or_default().push(row.item);
        }
    }
    let changed = before.into_iter().chain(queues.keys().cloned()).collect();
    save(&folder, &queues, &changed)
}

/// A computer taking over as main: the furthest copy it caught up from another computer (or, with
/// none further, its own copy), merged into its own queue, each item as it changed last. Its copy
/// is then gone. (A copy given takes the place of its own older one: an item the main dropped since
/// isn't brought back from it.)
pub fn take_over(store: &Store, setup: &str, given: Option<Vec<Row>>) -> Result<(), Error> {
    set_aside_moved(store)?;
    let base = match given {
        Some(rows) => rows,
        None if read_mark(store).is_some_and(|mark| mark.setup == setup) => copy_rows(store)?,
        None => Vec::new(),
    };
    put(&own_queues(store), base, &[], true)?;
    remove_copy(store)
}

/// A computer that moved its own items to the main and now takes over: the queue files it set
/// aside then go to `aside/`, out of the way of the main's queue it starts from.
fn set_aside_moved(store: &Store) -> Result<(), Error> {
    let marker = crate::queue::items::moved_path(store);
    if !marker.exists() {
        return Ok(());
    }
    let folder = own_queues(store);
    if folder.exists() && crate::queue::items::moved_contents_unchanged(store) {
        let at = jiff::Timestamp::now().as_millisecond();
        let aside = store.root.join("aside").join(format!("moved-{at}"));
        fs::create_dir_all(&aside)?;
        fs::rename(&folder, aside.join("queues"))?;
    }
    fs::remove_file(marker)?;
    store::wrote();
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

/// Rows put into this computer's own queue as given, in place of the same items (moved to the
/// queue a row names, where that changed).
pub fn replace_own(store: &Store, rows: Vec<Row>) -> Result<(), Error> {
    put(&own_queues(store), rows, &[], false)
}

/// Rows put into this computer's own queue, each kept as it changed last.
pub fn merge_own(store: &Store, rows: Vec<Row>) -> Result<(), Error> {
    put(&own_queues(store), rows, &[], true)
}

/// A main that's no longer the main: its queue becomes its read copy (merged with any copy it has),
/// to be brought up to date by the new main.
pub fn step_down(store: &Store, mark: Mark) -> Result<(), Error> {
    let own = own_rows(store)?;
    put(&copy_queues(store), own, &[], true)?;
    let folder = own_queues(store);
    for file in queue_files(&folder) {
        fs::remove_file(file)?;
    }
    store::wrote();
    write_mark(store, &mark)?;
    remove_main(store)
}

pub fn remove_copy(store: &Store) -> Result<(), Error> {
    match fs::remove_dir_all(copy_folder(store)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => {
            store::wrote();
            Ok(())
        }
    }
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
        take_over(&store, "lab", None).unwrap();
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
    fn a_released_computer_does_not_take_its_old_setups_copy() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        replace_own(&store, vec![row("usr_you", "a", 1, "Own")]).unwrap();
        replace(&store, vec![row("usr_you", "b", 1, "Old main")]).unwrap();
        write_mark(&store, &Mark { setup: "old".into(), ..Default::default() }).unwrap();
        take_over(&store, "new", None).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "Own".into())]);
        assert!(!copy_folder(&store).exists());
    }

    #[test]
    fn a_copy_given_takes_the_place_of_an_older_one_and_only_later_changes_are_given_back() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        apply(&store, vec![row("usr_you", "a", 1, "Dropped by the main since")], &[]).unwrap();
        take_over(&store, "lab", Some(vec![row("usr_you", "b", 2, "Given")])).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "Given".into())]);
        let mine = vec![row("usr_you", "a", 5, "Changed later here"), row("usr_you", "b", 1, "Older here"), row("usr_you", "c", 1, "Only here")];
        let theirs = vec![row("usr_you", "a", 4, "Main's"), row("usr_you", "b", 3, "Main's newer")];
        assert_eq!(titles(&newer_than(mine, &theirs)), [("usr_you".into(), "Changed later here".into()), ("usr_you".into(), "Only here".into())]);
    }
}
