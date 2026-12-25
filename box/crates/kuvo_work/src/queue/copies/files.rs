//! The rules of the copies as they're kept (`saved`): the main's count of its changes, a member's
//! read copy of the main's items and how far it goes, and the queue changing hands.

use crate::queue::{saved::Place, store::{self, Error, Store}};
use kuvo_store::work_queue::state;
use kuvo_peers::copies::page_ends;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io,
    sync::Arc,
};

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
    /// The computers known to follow this count: one of them at this position got there by it.
    /// While it's there, each change of the main's own items is counted as it's saved (`saved`), so
    /// the items are those at this position. None as it takes the queue over: what's in it isn't
    /// counted yet, and every copy is renewed once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<Vec<String>>,
}

/// An item as it's kept: its queue (whose it is) and its saved fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub owner: String,
    pub item: Value,
    /// The IDs of the changes in it that another computer asked for (`Made`), in one from another
    /// computer or for it: whichever is the main by then never makes one of them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<String>,
}

impl Row {
    pub fn new(owner: impl Into<String>, item: Value) -> Self {
        Self { owner: owner.into(), item, made: Vec::new() }
    }

    pub fn id(&self) -> Option<&str> {
        self.item["id"].as_str()
    }

    fn changed_at(&self) -> f64 {
        let at = |value: &Value| value["at"].as_f64().unwrap_or(0.0);
        at(&self.item["updated"]).max(at(&self.item["removed"]))
    }
}

pub fn read_mark(store: &Store) -> Option<Mark> {
    checked_mark(store).ok().flatten()
}

pub fn checked_mark(store: &Store) -> Result<Option<Mark>, Error> {
    store.state(state::COPY)
}

pub fn read_main(store: &Store) -> Option<MainMark> {
    checked_main(store).ok().flatten()
}

pub fn checked_main(store: &Store) -> Result<Option<MainMark>, Error> {
    store.state(state::MAIN)
}

pub fn write_main(store: &Store, mark: &MainMark) -> Result<(), Error> {
    store.put_state(state::MAIN, mark)
}

/// The main's count and the items at it, of one moment.
pub fn main_items(store: &Store) -> Result<Option<(MainMark, store::Items)>, Error> {
    let view = store.view()?;
    Ok(view.state(state::MAIN)?.map(|mark| (mark, view.items(&Place::Own))))
}

/// The same, and the changes in them that other computers asked for, by item.
pub fn main_queue(store: &Store) -> Result<Option<(MainMark, store::Items, HashMap<String, Vec<String>>)>, Error> {
    let (view, made) = store.view_and_made()?;
    Ok(view.state(state::MAIN)?.map(|mark| (mark, view.items(&Place::Own), made)))
}

/// Items as rows for another computer, each with what others asked for in it.
pub fn made_rows<'a>(items: impl IntoIterator<Item = &'a Arc<store::Item>>, made: &HashMap<String, Vec<String>>) -> Vec<Row> {
    with_made(items.into_iter().map(|item| row_of(item)).collect(), made)
}

/// Items as rows of the queue, as saved.
pub fn item_rows(items: &[Arc<store::Item>]) -> Vec<Row> {
    items.iter().map(|item| row_of(item)).collect()
}

fn row_of(item: &store::Item) -> Row {
    Row::new(item.owner.clone(), Value::Object((*item.saved).clone()))
}

/// Rows for another computer, each with what others asked for in it.
fn with_made(mut rows: Vec<Row>, made: &HashMap<String, Vec<String>>) -> Vec<Row> {
    for row in &mut rows {
        row.made = row.id().and_then(|id| made.get(id)).cloned().unwrap_or_default();
    }
    rows
}

fn rows(store: &Store, place: &Place) -> Result<Vec<Row>, Error> {
    Ok(item_rows(&store.view()?.items(place)))
}

/// This computer's own items, as saved: on the main, the whole queue.
pub fn own_rows(store: &Store) -> Result<Vec<Row>, Error> {
    rows(store, &Place::Own)
}

/// Of this computer's own items those that are `wanted`, as saved. The others aren't copied: with
/// much history, a second copy of the whole queue is what a start needs most memory for.
pub fn own_rows_where(store: &Store, wanted: impl Fn(&store::Item) -> bool) -> Result<Vec<Row>, Error> {
    let items = store.view()?.items(&Place::Own);
    Ok(items.iter().filter(|item| wanted(item)).map(|item| row_of(item)).collect())
}

/// The read copy, as saved.
pub fn copy_rows(store: &Store) -> Result<Vec<Row>, Error> {
    rows(store, &Place::Copy)
}

/// Exactly `rows` in a place.
fn replace(store: &Store, place: Place, rows: Vec<Row>) -> Result<(), Error> {
    let ids: HashSet<&str> = rows.iter().filter_map(Row::id).collect();
    let gone = store.view()?.items(&place).iter().filter(|item| !ids.contains(item.id.as_str())).map(|item| item.id.clone()).collect();
    store.save_items(place, rows, gone)
}

/// The main's change, kept in the copy: what the main sends takes the place of whatever the copy has.
pub fn apply_marked(store: &Store, mark: Mark, rows: Vec<Row>, gone: &[String]) -> Result<(), Error> {
    validate_rows(&rows)?;
    store.change(|| {
        store.save_items(Place::Copy, rows, gone.to_vec())?;
        store.put_state(state::COPY, &mark)?;
        settle_merges(store, &mark.setup, gone)
    })
}

/// The main's whole queue in place of the copy. What this computer changed later than it, under an
/// earlier main, is kept until a copy from the new one has those rows.
pub fn replace_marked(store: &Store, mark: Mark, rows: Vec<Row>) -> Result<(), Error> {
    validate_rows(&rows)?;
    store.change(|| {
        if checked_mark(store)?.is_some_and(|kept| kept.setup == mark.setup && kept.term < mark.term) {
            keep_merges(store, &mark.setup, newer_than(copy_rows(store)?, &rows))?;
        }
        replace(store, Place::Copy, rows)?;
        store.put_state(state::COPY, &mark)?;
        settle_merges(store, &mark.setup, &[])
    })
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
        let (view, made) = store.view_and_made()?;
        let rows = |place: &Place| item_rows(&view.items(place));
        if let Some(mark) = view.state::<MainMark>(state::MAIN)?.filter(|mark| mark.setup == setup) {
            return Self::new((mark.term, mark.seq), with_made(rows(&Place::Own), &made));
        }
        let pending = rows(&Place::Merge(setup.into()));
        let (at, rows) = match view.state::<Mark>(state::COPY)?.filter(|mark| mark.setup == setup) {
            Some(mark) => (mark.position(), merged_rows(rows(&Place::Copy), pending)),
            None => ((0, 0), pending),
        };
        Self::new(at, with_made(rows, &made))
    }

    pub(super) fn identified(self) -> Result<(Self, super::CopyDigest), Error> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let mut rows: Vec<_> = self.rows.iter().collect();
        rows.sort_unstable_by(|a, b| a.id().cmp(&b.id()));
        for row in rows {
            // Include owner and unknown fields. Keep integer values exact
            // and ignore differences in file order and object key order.
            let mut value = content(row);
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

/// Merges the furthest copies into this computer's own queue, in place of its read copy. A strictly
/// older copy must not bring back dropped items.
pub(super) fn take_over(store: &Store, main: &MainMark, given: Option<Replica>) -> Result<(), Error> {
    store.change(|| {
        let kept = checked_mark(store)?;
        let pending = pending_merges(store, &main.setup)?;
        let copy = copy_rows(store)?;
        // The first main (or one starting a new term) has no copy to take in: its own items are
        // the queue already.
        if given.is_some() || kept.is_some() || !pending.is_empty() || !copy.is_empty() {
            let base = match (kept.filter(|mark| mark.setup == main.setup), given) {
                (Some(local), Some(other)) if local.position() >= other.at => {
                    Replica::new(local.position(), copy)?.combine(other).rows
                }
                (_, Some(other)) => other.rows,
                (Some(_), None) => copy,
                (None, None) => Vec::new(),
            };
            let mut live = Vec::new();
            for row in merged_rows(own_rows(store)?, merged_rows(base, pending)) {
                if !crate::queue::items::has_deleted_receipt(store, row.id().expect("valid row"))? {
                    live.push(row);
                }
            }
            replace(store, Place::Own, live)?;
            remove_copy(store)?;
            replace(store, Place::Merge(main.setup.clone()), Vec::new())?;
        }
        store.remove_state(state::MOVED)?;
        write_main(store, main)
    })
}

fn validate_rows(rows: &[Row]) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    if rows.iter().any(|row| !store::owner_id(&row.owner) ||
        !row.id().is_some_and(|id| store::item_id(id) && seen.insert(id)) || !row.item["title"].is_string()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid saved Work Queue row").into());
    }
    Ok(())
}

/// Rows from an earlier main are only retired when the current main's copy shows the same row (or a
/// later edit). They're of one setup: another must neither see nor send these rows.
pub fn pending_merges(store: &Store, setup: &str) -> Result<Vec<Row>, Error> {
    rows(store, &Place::Merge(setup.into()))
}

/// The same, for the main.
pub fn merges_for_main(store: &Store, setup: &str) -> Result<Vec<Row>, Error> {
    let (view, made) = store.view_and_made()?;
    Ok(made_rows(view.items(&Place::Merge(setup.into())).iter(), &made))
}

pub fn keep_merges(store: &Store, setup: &str, rows: Vec<Row>) -> Result<(), Error> {
    if rows.is_empty() { return Ok(()) }
    let rows = merged_rows(pending_merges(store, setup)?, rows);
    validate_rows(&rows)?;
    store.save_items(Place::Merge(setup.into()), rows, Vec::new())
}

fn settle_merges(store: &Store, setup: &str, gone: &[String]) -> Result<(), Error> {
    let place = Place::Merge(setup.into());
    let view = store.view()?;
    let pending = view.items(&place);
    if pending.is_empty() { return Ok(()) }
    let copy = view.items(&Place::Copy);
    let by_id: HashMap<_, _> = copy.iter().map(|item| (&item.id, item)).collect();
    let settled = pending.iter()
        .filter(|item| gone.contains(&item.id)
            || by_id.get(&item.id).is_some_and(|kept| store::changed_at(kept) >= store::changed_at(item)))
        .map(|item| item.id.clone()).collect();
    store.save_items(place, Vec::new(), settled)
}

/// An ID already permanently retired on the main must not be reintroduced
/// by a delayed merge retry. The exact row digest prevents a stale receipt
/// from dropping a different pending row.
#[derive(Serialize, Deserialize)]
pub struct RetiredMerge {
    id: String,
    digest: String,
}

/// What a row says of its item. (What was asked for in it isn't kept for as long everywhere.)
fn content(row: &Row) -> Value {
    json!({"owner":row.owner,"item":row.item})
}

fn row_digest(row: &Row) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(&content(row)))
}

pub fn retire_merges(store: &Store, setup: &str, retired: &[RetiredMerge]) -> Result<(), Error> {
    let gone = pending_merges(store, setup)?.iter()
        .filter(|row| retired.iter().any(|receipt| row.id() == Some(receipt.id.as_str()) && row_digest(row) == receipt.digest))
        .filter_map(|row| row.id().map(str::to_owned)).collect();
    store.save_items(Place::Merge(setup.into()), Vec::new(), gone)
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

/// Rows put into this computer's own queue, each kept as it changed last.
pub fn merge_own(store: &Store, rows: Vec<Row>) -> Result<Vec<RetiredMerge>, Error> {
    validate_rows(&rows)?;
    let mut retired = Vec::new();
    let mut live = Vec::new();
    let own = store.view()?.items(&Place::Own);
    let kept: HashMap<&str, f64> = own.iter().map(|item| (item.id.as_str(), store::changed_at(item))).collect();
    for row in rows {
        let id = row.id().expect("validated row");
        if crate::queue::items::has_deleted_receipt(store, id)? {
            retired.push(RetiredMerge { id: id.into(), digest: row_digest(&row) });
        } else if kept.get(id).is_none_or(|at| row.changed_at() > *at) {
            live.push(row);
        }
    }
    store.save_items(Place::Own, live, Vec::new())?;
    Ok(retired)
}

/// A main that's no longer the main: its queue becomes its read copy (merged with any copy it has),
/// to be brought up to date by the new main.
pub fn step_down(store: &Store, mark: Mark) -> Result<(), Error> {
    store.change(|| {
        replace(store, Place::Copy, merged_rows(copy_rows(store)?, own_rows(store)?))?;
        store.put_state(state::COPY, &mark)?;
        replace(store, Place::Own, Vec::new())?;
        store.remove_state(state::MAIN)
    })
}

pub fn remove_copy(store: &Store) -> Result<(), Error> {
    store.change(|| {
        replace(store, Place::Copy, Vec::new())?;
        store.remove_state(state::COPY)
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn put_own(store: &Store, rows: Vec<Row>) {
        replace(store, Place::Own, rows).unwrap();
    }

    /// The main's items and its count of them are of one moment, so a restart goes on from where the
    /// others were sent. One that just took the queue over has counted nothing yet.
    #[test]
    fn a_change_of_the_mains_own_items_is_counted_as_it_is_saved() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mark = MainMark { setup: "lab".into(), term: 3, seq: 7, ready: true, known: None };
        write_main(&store, &mark).unwrap();
        put_own(&store, vec![row("usr_you", "a", 1, "Sow")]);
        assert_eq!(read_main(&store).unwrap().seq, 7);
        let mark = MainMark { known: Some(vec!["member".into()]), ..mark };
        write_main(&store, &mark).unwrap();
        store.change(|| {
            store.save_items(Place::Own, vec![row("usr_you", "b", 1, "Reap")], Vec::new())?;
            store.save_items(Place::Own, vec![row("usr_you", "c", 1, "Rest")], Vec::new())
        }).unwrap();
        store.save_items(Place::Own, vec![row("usr_you", "b", 1, "Reap")], Vec::new()).unwrap();
        store.save_items(Place::Copy, vec![row("usr_you", "d", 1, "Not its own")], Vec::new()).unwrap();
        drop(store);
        let (kept, items) = main_items(&Store::new(home.path())).unwrap().unwrap();
        assert_eq!((kept, items.len()), (MainMark { seq: 8, ..mark }, 3));
    }

    #[test]
    fn a_change_from_the_main_moves_an_item_between_queues_and_takes_one_out() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mark = |seq| Mark { setup: "lab".into(), main: "new".into(), term: 2, seq };
        replace_marked(&store, mark(1), vec![row("usr_you", "a", 1, "Before"), row("usr_you", "b", 3, "Second")]).unwrap();
        let moved = row("ses_other", "a", 2, "After");
        let gone = row("usr_you", "b", 3, "Second").id().unwrap().to_owned();
        apply_marked(&store, mark(2), vec![moved.clone()], &[gone]).unwrap();
        drop(store);
        let store = Store::new(home.path());
        assert_eq!(copy_rows(&store).unwrap(), [moved]);
        assert_eq!(read_mark(&store), Some(mark(2)));
        assert!(store.items().unwrap().iter().all(|item| item.on_main));
    }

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
        Row::new(owner, json!({"id":format!("wqi_{}", letter.repeat(20)),"title":title,"status":"todo",
            "created":stamp,"updated":stamp}))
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
    fn taking_over_keeps_each_items_latest_change_and_stepping_down_keeps_all_of_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        put_own(&store, vec![row("usr_you", "a", 9, "Own newer"), row("usr_you", "c", 1, "Own only")]);
        replace(&store, Place::Copy, vec![row("usr_you", "a", 3, "Copy older"), row("usr_you", "b", 4, "Copy only")]).unwrap();
        store.put_state(state::COPY, &Mark { setup: "lab".into(), ..Default::default() }).unwrap();
        take_over(&store, &MainMark { setup: "lab".into(), term: 2, ready: true, ..Default::default() }, None).unwrap();
        merge_own(&store, vec![row("usr_you", "b", 8, "Caught up")]).unwrap();
        assert_eq!(
            titles(&own_rows(&store).unwrap()),
            [("usr_you".into(), "Caught up".into()), ("usr_you".into(), "Own newer".into()), ("usr_you".into(), "Own only".into())]
        );
        assert!(copy_rows(&store).unwrap().is_empty() && read_mark(&store).is_none());
        let mark = Mark { setup: "set".into(), main: "key".into(), term: 2, seq: 7 };
        write_main(&store, &MainMark { setup: "set".into(), term: 2, seq: 7, ready: true, known: None }).unwrap();
        step_down(&store, mark.clone()).unwrap();
        assert!(own_rows(&store).unwrap().is_empty());
        assert_eq!(copy_rows(&store).unwrap().len(), 3);
        assert_eq!(read_mark(&store), Some(mark));
        assert_eq!(read_main(&store), None);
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
        take_over(&next, &MainMark { setup: "lab".into(), term: 2, seq: 0, ready: true, known: None }, given).unwrap();
        // The next main accepts an unrelated priority edit before its first whole copy arrives.
        let mut edit = own_rows(&next).unwrap();
        edit[0].item["updated"]["at"] = json!(10);
        edit[0].item["priority"] = json!("high");
        put_own(&next, edit);
        let whole = own_rows(&next).unwrap();
        let later = newer_than(copy_rows(&peer).unwrap(), &whole);
        keep_merges(&peer, "lab", later).unwrap();
        replace_marked(&peer, Mark { setup: "lab".into(), main: "new".into(), term: 2, seq: 2 }, whole).unwrap();
        merge_own(&next, pending_merges(&peer, "lab").unwrap()).unwrap();
        assert_eq!(own_rows(&next).unwrap()[0].item["title"], "Confirmed");
    }

    #[test]
    fn a_failed_takeover_reuses_the_complete_copy_once_it_can_be_saved() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let key = [2; 32];
        let mut catching = super::super::CatchUp::new("lab", 2, [key].into_iter());
        catching.answers.insert(key, (1, 7));
        assert_eq!(catching.next_giver((1, 6)), Some(key));
        deliver(&mut catching, key, (1, 7), vec![row("usr_you", "a", 9, "Confirmed")]);
        let now = tokio::time::Instant::now();
        let mark = MainMark { setup: "lab".into(), term: 2, seq: 0, ready: true, known: None };
        store.put_state(state::COPY, &json!("not a mark")).unwrap();
        let mut attempt = |at| -> Result<_, std::time::Duration> {
            let input = catching.begin_takeover(at)?;
            Ok(take_over(&store, &mark, input.as_deref().cloned()))
        };
        let seconds = std::time::Duration::from_secs;
        assert!(attempt(now).unwrap().is_err());
        assert_eq!(attempt(now).unwrap_err(), seconds(5));
        assert!(attempt(now + seconds(5)).unwrap().is_err());
        assert_eq!(attempt(now + seconds(5)).unwrap_err(), seconds(10));
        store.remove_state(state::COPY).unwrap();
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
        take_over(&store, &MainMark { setup: "lab".into(), term: 3, seq: 0, ready: true, known: None }, catching.given.map(std::sync::Arc::unwrap_or_clone)).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "First".into()), ("usr_you".into(), "Second".into())]);
    }

    #[test]
    fn a_confirmed_later_row_is_held_until_the_new_main_copies_it_back() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let later = row("usr_you", "a", 9, "Confirmed later");
        let mark = Mark { setup: "lab".into(), main: "new".into(), term: 2, seq: 1 };
        replace(&store, Place::Copy, vec![later.clone()]).unwrap();
        store.put_state(state::COPY, &Mark { setup: "lab".into(), main: "old".into(), term: 1, seq: 10 }).unwrap();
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
    fn a_delayed_merge_cannot_recreate_a_permanently_deleted_item() {
        let home = tempfile::tempdir().unwrap();
        let main = Store::new(home.path());
        let other_home = tempfile::tempdir().unwrap();
        let member = Store::new(other_home.path());
        let old = row("usr_you", "a", 1, "Gone");
        main.put_fence(kuvo_store::work_queue::Fence::Deleted, old.id().unwrap(), json!({"id":old.id()})).unwrap();
        keep_merges(&member, "lab", vec![old.clone()]).unwrap();
        let retired = merge_own(&main, vec![old]).unwrap();
        assert_eq!(retired.len(), 1);
        assert!(own_rows(&main).unwrap().is_empty());
        retire_merges(&member, "lab", &retired).unwrap();
        assert!(pending_merges(&member, "lab").unwrap().is_empty());
    }

    #[test]
    fn a_released_computer_does_not_take_its_old_setups_copy() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        put_own(&store, vec![row("usr_you", "a", 1, "Own")]);
        replace(&store, Place::Copy, vec![row("usr_you", "b", 1, "Old main")]).unwrap();
        store.put_state(state::COPY, &Mark { setup: "old".into(), ..Default::default() }).unwrap();
        take_over(&store, &MainMark { setup: "new".into(), term: 2, ready: true, ..Default::default() }, None).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "Own".into())]);
        assert!(copy_rows(&store).unwrap().is_empty() && read_mark(&store).is_none());
    }

    #[test]
    fn a_copy_given_takes_the_place_of_an_older_one_and_only_later_changes_are_given_back() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        replace(&store, Place::Copy, vec![row("usr_you", "a", 1, "Dropped by the main since")]).unwrap();
        take_over(&store, &MainMark { setup: "lab".into(), term: 2, ready: true, ..Default::default() }, Some(Replica::new((1, 7), vec![row("usr_you", "b", 2, "Given")]).unwrap())).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "Given".into())]);
        let mine = vec![row("usr_you", "a", 5, "Changed later here"), row("usr_you", "b", 1, "Older here"), row("usr_you", "c", 1, "Only here")];
        let theirs = vec![row("usr_you", "a", 4, "Main's"), row("usr_you", "b", 3, "Main's newer")];
        assert_eq!(titles(&newer_than(mine, &theirs)), [("usr_you".into(), "Changed later here".into()), ("usr_you".into(), "Only here".into())]);
    }
}
