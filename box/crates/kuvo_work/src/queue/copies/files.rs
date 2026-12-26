//! The rules of the copies as they're kept (`saved`): the main's count of its changes, a member's
//! read copy of the main's items and how far it goes, and the queue changing hands.

use super::reconcile::{self, Links};
use super::steps::{self, Applying, Diff};
use crate::queue::{saved::{Place, View}, store::{self, Error, Store}};
use kuvo_store::work_queue::{Made, change, state};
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
    /// What the queue was then (`steps`). None where it wasn't counted that way yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub check: String,
}

impl Mark {
    /// Which of two copies goes further: a later term, then more changes in it.
    pub fn position(&self) -> (u64, u64) {
        (self.term, self.seq)
    }

    /// The check of its copy, these items.
    pub fn checked(&self, items: &store::Items) -> String {
        if self.check.is_empty() { steps::check_of(items, self.position()) } else { self.check.clone() }
    }
}

/// The main's own count: its term, its changes in it, and whether it caught up before taking writes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MainMark {
    pub setup: String,
    pub term: u64,
    pub seq: u64,
    pub ready: bool,
    /// What its items are at this count (`steps`). Each change of them is counted, and this renewed,
    /// as it's saved (`saved`). None where it wasn't counted that way yet.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub check: String,
}

impl MainMark {
    pub fn position(&self) -> (u64, u64) {
        (self.term, self.seq)
    }

    /// The check of its items, these.
    pub fn checked(&self, items: &store::Items) -> String {
        if self.check.is_empty() { steps::check_of(items, self.position()) } else { self.check.clone() }
    }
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

    pub(super) fn changed_at(&self) -> f64 {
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

/// The same, and what other computers asked for in them, by item.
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

pub(in crate::queue) fn links_of(items: &[Arc<store::Item>]) -> Links {
    Links::of(items.iter().map(|item| (item.id.as_str(), item.saved.get("number"), item.saved.get("events"))))
}

pub(in crate::queue) fn row_of(item: &store::Item) -> Row {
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

fn absent(store: &Store, place: &Place, rows: &[Row]) -> Result<Vec<String>, Error> {
    let ids: HashSet<&str> = rows.iter().filter_map(Row::id).collect();
    Ok(store.view()?.items(place).iter().filter(|item| !ids.contains(item.id.as_str())).map(|item| item.id.clone()).collect())
}

/// Exactly `rows` in a place.
fn replace(store: &Store, place: Place, rows: Vec<Row>) -> Result<(), Error> {
    let gone = absent(store, &place, &rows)?;
    store.adopt(place, rows, gone)
}

fn replace_copy(store: &Store, mark: Mark, rows: Vec<Row>, withholds: bool) -> Result<(), Error> {
    let gone = absent(store, &Place::Copy, &rows)?;
    store.adopt_copy(mark, rows, gone, withholds).map(drop)
}

/// What became of changes another computer sent.
#[derive(Debug, PartialEq, Eq)]
pub enum Took {
    /// They're in the copy now, or were already.
    In,
    /// The copy isn't at where they begin: it was at this check.
    Not(String),
}

/// The main's changes, taken into the copy: all of them, with what others asked for in them, or none.
pub fn take_steps(store: &Store, setup: &str, main: &str, diffs: &[Diff]) -> Result<Took, Error> {
    take_steps_of(store, setup, main, diffs, true)
}

/// `withholds`: see `Store::adopt_copy`.
pub fn take_steps_of(store: &Store, setup: &str, main: &str, diffs: &[Diff], withholds: bool) -> Result<Took, Error> {
    let Some(last) = diffs.last() else { return Ok(Took::In) };
    let view = store.view()?;
    let Some(mark) = view.state::<Mark>(state::COPY)?.filter(|mark| mark.setup == setup) else { return Ok(Took::Not(String::new())) };
    let copy = view.items(&Place::Copy);
    let own = mark.checked(&copy);
    let start = diffs.iter().rposition(|diff| diff.check == own).map_or(0, |at| at + 1);
    // (One that came twice, and the copy went on since.)
    if start == diffs.len() || went_on(store, &last.check, &own)? {
        return Ok(Took::In);
    }
    let diffs = &diffs[start..];
    let mut applying = Applying::new(&copy, mark.position(), own.clone());
    let mut kept = Vec::new();
    for diff in diffs {
        let before = applying.check.clone();
        let mut diff = diff.clone();
        if !applying.take_and_keep(&mut diff) { return Ok(Took::Not(own)); }
        diff.was = std::mem::take(&mut applying.was);
        kept.push((before, diff));
    }
    let (at, check) = (applying.at, applying.check.clone());
    let done = applying.done(diffs)?;
    validate_rows(&done.rows)?;
    store.change(|| {
        for (id, item) in done.made {
            if let Some(at) = steps::deleted_at(&item, &id) {
                super::deletions::remember(store, setup, &item, at)?;
                continue;
            }
            store.put_made(&id, Made { item, answer: None, at: kuvo_store::now_ms() })?;
        }
        let mark = Mark { setup: setup.into(), main: main.into(), term: at.0, seq: at.1, check };
        if store.adopt_copy(mark, done.rows, done.gone.clone(), withholds)? {
            for (before, diff) in kept { store.put_step(before, diff)?; }
        }
        settle_merges(store, setup, &done.gone)
    })?;
    Ok(Took::In)
}

/// Rows of the main's in place of the copy's, and those it took out.
pub fn apply_marked(store: &Store, mark: Mark, rows: Vec<Row>, gone: &[String]) -> Result<(), Error> {
    validate_rows(&rows)?;
    store.change(|| {
        store.adopt_copy(mark.clone(), rows, gone.to_vec(), true)?;
        settle_merges(store, &mark.setup, gone)
    })
}

/// The check of this computer's copy: nothing where it has none of this setup's.
pub fn copy_check(store: &Store, setup: &str) -> Result<String, Error> {
    let view = store.view()?;
    Ok(view.state::<Mark>(state::COPY)?.filter(|mark| mark.setup == setup).map(|mark| mark.checked(&view.items(&Place::Copy))).unwrap_or_default())
}

/// Whether the copy is at `check`, or was already and has gone on.
pub fn has_check(store: &Store, setup: &str, check: &str) -> Result<bool, Error> {
    let own = copy_check(store, setup)?;
    Ok(!own.is_empty() && (own == check || went_on(store, check, &own)?))
}

/// Whether the changes kept here lead from `check` to `own`. (They can lead somewhere else: this
/// computer took a whole queue since that didn't come of them.)
fn went_on(store: &Store, check: &str, own: &str) -> Result<bool, Error> {
    store.steps_lead(check, own)
}

/// The main says its queue is at `check`: the same, and kept that it's this main's.
pub fn stands(store: &Store, setup: &str, main: &str, check: &str) -> Result<bool, Error> {
    if !has_check(store, setup, check)? { return Ok(false) }
    if let Some(mark) = checked_mark(store)?.filter(|mark| mark.main != main || mark.check.is_empty()) {
        let check = copy_check(store, setup)?;
        store.put_state(state::COPY, &Mark { main: main.into(), check, ..mark })?;
    }
    Ok(true)
}

/// Where the copy is, if it went on from where the main says it is now: the main was put back to an
/// earlier day. (Or that was said just before the change that's here: asking the main tells.)
pub fn ahead_of(store: &Store, setup: &str, check: &str) -> Result<Option<String>, Error> {
    let own = copy_check(store, setup)?;
    Ok((own != check && has_check(store, setup, check)?).then_some(own))
}

/// Whether the main's whole queue, at `check`, takes the place of the copy: the main sent it as it
/// doesn't know `from`, where the copy is, so the copy isn't one of its queue. (Its own can come of an
/// earlier day than the copy: it was put back to that. What the copy went through from there isn't the
/// main's then.) One that came late, to a copy that went on since, doesn't.
pub fn replaces(store: &Store, setup: &str, check: &str, from: &str) -> Result<bool, Error> {
    let own = copy_check(store, setup)?;
    Ok(own != check && (own == from || !has_check(store, setup, check)?))
}

/// What the main sent of its queue.
#[derive(Clone, Debug)]
pub enum Said {
    Changes(Vec<Diff>),
    /// All of it, for a copy at this check.
    Whole(String),
    /// Where it is now.
    At,
    /// A change it asks to be held.
    Hold,
}

/// What becomes of what the main said, the last of it at `check`, where the copy stays as it is.
/// None: something is to be saved.
pub fn as_it_is(store: &Store, setup: &str, main: &str, check: &str, said: &Said) -> Result<Option<Took>, Error> {
    if checked_main(store)?.is_some_and(|was| was.setup == setup) { return Ok(None) }
    if let Said::Whole(from) = said && replaces(store, setup, check, from)? { return Ok(None) }
    let view = store.view()?;
    let mark = view.state::<Mark>(state::COPY)?.filter(|mark| mark.setup == setup);
    if matches!(said, Said::At) && let Some(ahead) = ahead_of(store, setup, check)? { return Ok(Some(Took::Not(ahead))) }
    let diffs = if let Said::Changes(diffs) = said { diffs.as_slice() } else { &[] };
    if has_check(store, setup, check)? {
        return Ok(mark.is_some_and(|mark| mark.main == main && !mark.check.is_empty()).then_some(Took::In));
    }
    let Some(mark) = mark else { return Ok(Some(Took::Not(String::new()))) };
    let copy = view.items(&Place::Copy);
    let own = mark.checked(&copy);
    let start = diffs.iter().rposition(|diff| diff.check == own).map_or(0, |at| at + 1);
    let mut applying = Applying::new(&copy, mark.position(), own.clone());
    let leads = !diffs.is_empty() && diffs[start..].iter().all(|diff| applying.take(diff));
    Ok((!leads).then_some(Took::Not(own)))
}

/// Where what this computer holds of a setup's queue is, and its check: its own, where it's the main
/// (or was, and nothing took it from it), else its copy.
pub fn held(store: &Store, setup: &str) -> Result<Option<(steps::Position, String)>, Error> {
    held_in(&*store.view()?, setup)
}

/// The changes that lead from `check` to what this computer holds, and the check they end at. None:
/// that isn't known any more.
pub fn changes_since(store: &Store, setup: &str, check: &str) -> Result<Option<(Vec<Value>, String)>, Error> {
    let (view, steps) = store.view_and_steps(check)?;
    let (Some(steps), Some((_, now))) = (steps, held_in(&view, setup)?) else { return Ok(None) };
    let last = steps.last().map_or(Some(check), |last| last["check"].as_str());
    Ok((last == Some(now.as_str())).then_some((steps, now)))
}

fn held_in(view: &View, setup: &str) -> Result<Option<(steps::Position, String)>, Error> {
    let main = view.state::<MainMark>(state::MAIN)?.filter(|mark| mark.setup == setup);
    let copy = view.state::<Mark>(state::COPY)?.filter(|mark| mark.setup == setup);
    Ok(match (main, copy) {
        (Some(main), copy) if copy.as_ref().is_none_or(|copy| main.position() >= copy.position()) =>
            Some((main.position(), main.checked(&view.items(&Place::Own)))),
        (_, copy) => copy.map(|copy| (copy.position(), copy.checked(&view.items(&Place::Copy)))),
    })
}

/// The main's whole queue in place of the copy. What this computer has of a later time than it is kept
/// until the main has it: it's of an earlier main, or of this one from before it was put back to an
/// earlier day. (What the main deleted for good since is among them: it says so, `merge_own`.)
pub fn replace_marked(store: &Store, mark: Mark, rows: Vec<Row>) -> Result<(), Error> {
    replace_marked_of(store, mark, rows, true)
}

/// `withholds`: see `Store::adopt_copy`.
pub fn replace_marked_of(store: &Store, mark: Mark, rows: Vec<Row>, withholds: bool) -> Result<(), Error> {
    validate_rows(&rows)?;
    store.change(|| {
        if checked_mark(store)?.is_some_and(|kept| kept.setup == mark.setup) {
            let mut changes = Vec::new();
            for row in newer_than(copy_rows(store)?, &rows) {
                if !crate::queue::items::has_deleted_receipt(store, Some(&mark.setup), row.id().expect("valid item"))? {
                    changes.push(row);
                }
            }
            keep_merges(store, &mark.setup, changes)?;
            // Remember only receipts missing from the main. It just sent us
            // everything else. Keep this difference even across a restart.
            let pending = store.view()?.items(&Place::Merge(mark.setup.clone()));
            if !pending.is_empty() {
                let (_, made) = store.view_and_made()?;
                let known: HashMap<_, _> = rows.iter().filter_map(|row| Some((row.id()?, &row.made))).collect();
                for item in pending.iter() {
                    let Some(have) = known.get(item.id.as_str()) else {
                        continue;
                    };
                    let have: HashSet<_> = have.iter().collect();
                    let missing: Vec<_> = made
                        .get(&item.id)
                        .into_iter()
                        .flatten()
                        .filter(|id| !have.contains(id))
                        .collect();
                    let key = format!("{} {}", mark.setup, item.id);
                    if !have.is_empty() || !missing.is_empty() || store.kept_change(change::MERGE_MADE, &key)?.is_some() {
                        store.put_change(change::MERGE_MADE, &key, &missing)?;
                    }
                }
            }
        }
        replace_copy(store, mark.clone(), rows, withholds)?;
        settle_merges(store, &mark.setup, &[])
    })
}

pub fn merged_rows(kept: Vec<Row>, incoming: Vec<Row>) -> Vec<Row> {
    let links = [&kept, &incoming].map(|rows| Links::of_rows(rows));
    let mut positions = HashMap::<String, usize>::new();
    let mut merged: Vec<Row> = Vec::new();
    for row in kept.into_iter().chain(incoming) {
        let Some(id) = row.id().map(str::to_owned) else { continue };
        if let Some(index) = positions.get(&id).copied() {
            merged[index] = reconcile::join_in((&merged[index], &links[0]), (&row, &links[1]));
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

    /// All of what `held` says, for a new main. (What this computer changed later than its copy goes
    /// to the new main by itself: `merges_for_main`.)
    pub(super) fn held(store: &Store, setup: &str) -> Result<Option<(Self, String)>, Error> {
        let (view, made) = store.view_and_made()?;
        let Some((at, check)) = held_in(&view, setup)? else { return Ok(None) };
        let main = view.state::<MainMark>(state::MAIN)?.is_some_and(|mark| mark.setup == setup && mark.position() == at);
        let rows = item_rows(&view.items(if main { &Place::Own } else { &Place::Copy }));
        Ok(Some((Self::new(at, with_made(rows, &made))?, check)))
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
                if !crate::queue::items::has_deleted_receipt(store, Some(&main.setup), row.id().expect("valid row"))? {
                    live.push(row);
                }
            }
            renumber(&[], &mut live, &store.computer);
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
#[cfg(test)]
pub fn merges_for_main(store: &Store, setup: &str) -> Result<Vec<Row>, Error> {
    let (view, made) = store.view_and_made()?;
    Ok(made_rows(view.items(&Place::Merge(setup.into())).iter(), &made))
}

/// A return is relative to the main's version, not the backup. Send only what
/// it lacks. An item the main doesn't have at all goes as it did before.
pub(super) fn returning(store: &Store, setup: &str, patches: bool) -> Result<Vec<Value>, Error> {
    use kuvo_peers::copies::patch;
    let (view, made) = store.view_and_made()?;
    let copy = view.items(&Place::Copy);
    let by_id: HashMap<_, _> = copy.iter().map(|item| (item.id.as_str(), item)).collect();
    let mut rows = Vec::new();
    let pending = made_rows(view.items(&Place::Merge(setup.into())).iter(), &made);
    let links = [links_of(&copy), Links::of_rows(&pending)];
    for mut row in pending {
        if let Some(base) = row.id().and_then(|id| by_id.get(id)) {
            row = reconcile::join_in((&row_of(base), &links[0]), (&row, &links[1]));
            if let Some(missing) = store.kept_change(change::MERGE_MADE, &format!("{setup} {}", base.id))? {
                let missing: HashSet<String> = serde_json::from_value(missing).map_err(io::Error::other)?;
                row.made.retain(|id| missing.contains(id));
            }
            if patches {
                let before = steps::document(&base.owner, &base.saved);
                let after = steps::document(&row.owner, row.item.as_object().expect("saved item"));
                if let Some(mut change) = patch::between(&before, &after) {
                    steps::shorten(&before, &after, &mut change);
                    rows.push(json!([
                        base.id,
                        kuvo_wire::keys::encode(&base.digest()[..8]),
                        change,
                        row.made
                    ]));
                }
                continue;
            }
            // Beta 104 compares updated alone. A return of an assignment or hold
            // must advance it there too.
            let at = store::changed_at(base) as i64;
            if row.changed_at() <= at as f64 {
                row.item["updated"]["at"] = at.saturating_add(1).into();
            }
        }
        rows.push(json!(row));
    }
    Ok(rows)
}

/// A concurrent write invalidates only the affected patch. Its sender keeps
/// that change, learns the new base through the normal steps, and rebases.
pub(super) fn returned(store: &Store, rows: Vec<Value>) -> Result<Vec<RetiredMerge>, Error> {
    let own = store.shared_items()?;
    let by_id: HashMap<_, _> = own.iter().map(|item| (item.id.as_str(), item)).collect();
    let mut incoming = Vec::new();
    for row in rows {
        if row.is_object() {
            incoming.push(serde_json::from_value(row).map_err(io::Error::other)?);
            continue;
        }
        let (id, check, patch, made): (String, String, Value, Vec<String>) =
            serde_json::from_value(row).map_err(io::Error::other)?;
        let Some(base) = by_id
            .get(id.as_str())
            .filter(|item| kuvo_wire::keys::encode(&item.digest()[..8]) == check)
        else {
            continue;
        };
        let before = steps::document(&base.owner, &base.saved);
        let item = steps::expand(&before, &patch)
            .filter(|item| item["id"] == id)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        let owner = item["owner"].as_str().unwrap_or_default().to_owned();
        incoming.push(Row { owner, item, made });
    }
    merge_own(store, incoming)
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
    let links = [&copy, &pending].map(|items| links_of(items));
    let settled = pending.iter()
        .filter(|item| gone.contains(&item.id)
            || by_id.get(&item.id).is_some_and(|kept| {
                let row = row_of(kept);
                reconcile::join_in((&row, &links[0]), (&row_of(item), &links[1])).item == row.item
            }))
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
    let links = [theirs, &mine].map(Links::of_rows);
    let theirs: HashMap<_, _> = theirs.iter().filter_map(|row| Some((row.id()?, row))).collect();
    mine.into_iter()
        .filter_map(|row| {
            let Some(main) = theirs.get(row.id()?) else {
                return Some(row);
            };
            let mut merged = reconcile::join_in((main, &links[0]), (&row, &links[1]));
            merged.made = row.made;
            (merged.item != main.item).then_some(merged)
        })
        .collect()
}

/// Rows put into this computer's own queue, each kept as it changed last.
pub fn merge_own(store: &Store, rows: Vec<Row>) -> Result<Vec<RetiredMerge>, Error> {
    validate_rows(&rows)?;
    let mut retired = Vec::new();
    let mut live = Vec::new();
    let own = store.view()?.items(&Place::Own);
    let kept: HashMap<_, _> = own.iter().map(|item| (item.id.as_str(), item)).collect();
    let links = [links_of(&own), Links::of_rows(&rows)];
    let setup = checked_main(store)?.map(|main| main.setup);
    for row in rows {
        let id = row.id().expect("validated row");
        if crate::queue::items::has_deleted_receipt(store, setup.as_deref(), id)? {
            retired.push(RetiredMerge {
                id: id.into(),
                digest: row_digest(&row),
            });
        } else if let Some(item) = kept.get(id) {
            let here = row_of(item);
            let merged = reconcile::join_in((&here, &links[0]), (&row, &links[1]));
            if merged.item != here.item || !merged.made.is_empty() {
                live.push(merged);
            }
        } else {
            live.push(row);
        }
    }
    renumber(&own, &mut live, &store.computer);
    store.adopt(Place::Own, live, Vec::new())?;
    Ok(retired)
}

/// Where an item that comes in (`live`) has the number of another one, the one made first keeps it.
/// (A main that was put back to an earlier day gives the numbers it gave since once more.) The other is
/// added to `live` without it, and gets a new one like any that has none.
fn renumber(own: &[Arc<store::Item>], live: &mut Vec<Row>, computer: &str) {
    let number = |item: &Value| store::positive_integer(&item["number"]).map(|n| n as u64);
    let first = |item: &Value| {
        (
            item["created"]["at"].as_f64().unwrap_or(0.0) as i64,
            item["id"].as_str().unwrap_or_default().to_owned(),
        )
    };
    let mut coming = HashMap::<u64, Vec<usize>>::new();
    for (at, row) in live.iter().enumerate() {
        if let Some(number) = number(&row.item) {
            coming.entry(number).or_default().push(at);
        }
    }
    let replaced: HashSet<String> = live.iter().filter_map(|row| row.id().map(str::to_owned)).collect();
    for item in own.iter().filter(|item| !replaced.contains(&item.id)) {
        if let Some(all) = item.number.and_then(|number| coming.get_mut(&(number as u64))) {
            all.push(live.len());
            live.push(row_of(item));
        }
    }
    let mut kept_as_is = HashSet::new();
    for (number, mut all) in coming {
        all.sort_by_cached_key(|at| first(&live[*at].item));
        if !replaced.contains(live[all[0]].id().unwrap_or_default()) {
            kept_as_is.insert(all[0]);
        }
        for at in &all[1..] {
            let item = &mut live[*at].item;
            let before = item.clone();
            item.as_object_mut().expect("an item").remove("number");
            if item["source"].is_object() {
                item["renumber"] = true.into();
            }
            let now = kuvo_store::now_ms();
            crate::queue::items::number_note(
                item,
                format!("This was #{number}. Another item had that number first, so this one has a new one."),
                now,
            );
            reconcile::record(&before, item, computer, now);
        }
    }
    let mut at = 0;
    live.retain(|_| {
        at += 1;
        !kept_as_is.contains(&(at - 1))
    });
}

/// A main that's no longer the main: its queue becomes its read copy (merged with any copy it has),
/// to be brought up to date by the new main.
/// (Where nothing but its own is in that copy, it's still what its last change left.)
pub fn step_down(store: &Store, setup: String, main: String, (term, seq): steps::Position) -> Result<(), Error> {
    store.change(|| {
        let view = store.view()?;
        let check = match view.state::<MainMark>(state::MAIN)? {
            Some(main) if view.items(&Place::Copy).is_empty() => main.checked(&view.items(&Place::Own)),
            _ => String::new(),
        };
        let rows = merged_rows(copy_rows(store)?, own_rows(store)?);
        replace_copy(store, Mark { setup, main, term, seq, check }, rows, true)?;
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
    mod recovery { include!("recovery_tests.rs"); }
    use super::*;

    fn put_own(store: &Store, rows: Vec<Row>) {
        let ids: HashSet<_> = rows.iter().filter_map(Row::id).collect();
        let gone = store.shared_items().unwrap().iter().filter(|i| !ids.contains(i.id.as_str())).map(|i| i.id.clone()).collect();
        store.save_items(Place::Own, rows, gone).unwrap();
    }

    /// The main's items, its count of them and what changed are saved at one moment: a restart goes on
    /// from there, and another computer with the queue as it was gets there by what's kept.
    #[test]
    fn a_change_of_the_mains_own_items_is_counted_as_it_is_saved() {
        let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (store, copy) = (Store::new(home.path()), Store::new(other.path()));
        write_main(&store, &MainMark { setup: "lab".into(), term: 3, seq: 7, ready: true, check: String::new() }).unwrap();
        put_own(&store, vec![row("usr_you", "a", 1, "Sow")]);
        let first = read_main(&store).unwrap();
        assert_eq!((first.seq, first.check.len()), (8, 11));
        let copied = Mark { setup: "lab".into(), main: "main".into(), term: 3, seq: 8, check: first.check.clone() };
        replace_marked(&copy, copied.clone(), own_rows(&store).unwrap()).unwrap();
        store.change(|| {
            store.save_items(Place::Own, vec![row("usr_you", "b", 1, "Reap")], Vec::new())?;
            store.put_made("asked", Made { item: row("usr_you", "b", 1, "").id().unwrap().into(), answer: None, at: 1 })?;
            store.save_items(Place::Own, vec![row("usr_you", "c", 1, "Rest")], Vec::new())
        }).unwrap();
        // Saved as it was, or its answer kept later: nothing to tell.
        store.save_items(Place::Own, vec![row("usr_you", "b", 1, "Reap")], Vec::new()).unwrap();
        store.put_made("asked", Made { item: row("usr_you", "b", 1, "").id().unwrap().into(), answer: Some(json!("Done.")), at: 1 }).unwrap();
        store.save_items(Place::Copy, vec![row("usr_you", "d", 1, "Not its own")], Vec::new()).unwrap();
        drop(store);
        let store = Store::new(home.path());
        let (kept, items) = main_items(&store).unwrap().unwrap();
        assert_eq!((kept.seq, items.len()), (9, 3));
        let steps = store.steps_since(&first.check).unwrap().unwrap();
        assert_eq!(steps.len(), 1);
        let diffs: Vec<Diff> = steps.into_iter().map(|step| serde_json::from_value(step).unwrap()).collect();
        assert_eq!(take_steps(&copy, "lab", "main", &diffs).unwrap(), Took::In);
        assert_eq!(take_steps(&copy, "lab", "main", &diffs).unwrap(), Took::In, "it came twice");
        assert_eq!(copy_rows(&copy).unwrap(), own_rows(&store).unwrap());
        assert_eq!(read_mark(&copy), Some(Mark { seq: 9, check: kept.check.clone(), ..copied.clone() }));
        assert!(copy.made("asked").unwrap().is_some(), "it never does that again as the main");
        assert_eq!(copy.steps_since(&first.check).unwrap().unwrap().len(), 1, "and knows what another one lacks");
        // The main's queue again, after another one that didn't come of its changes: it isn't there yet.
        let elsewhere = Mark { seq: 12, check: "elsewhere".into(), ..copied };
        replace_marked(&copy, elsewhere, vec![row("usr_you", "a", 1, "Never on the main")]).unwrap();
        assert!(!has_check(&copy, "lab", &kept.check).unwrap() && !has_check(&copy, "lab", &first.check).unwrap());
        assert_eq!(as_it_is(&copy, "lab", "main", &kept.check, &Said::Whole(first.check.clone())).unwrap(), None);
        assert_eq!(take_steps(&copy, "lab", "main", &diffs).unwrap(), Took::Not("elsewhere".into()));
    }

    /// A computer that takes over says so with its first change, and what it adds of its own to what
    /// the others hold is a change like any other.
    #[test]
    fn a_new_main_goes_on_from_the_copy_it_has() {
        let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (next, peer) = (Store::new(home.path()), Store::new(other.path()));
        let rows = vec![row("usr_you", "a", 1, "Sow"), row("usr_you", "b", 1, "Reap")];
        let mark = Mark { setup: "lab".into(), main: "old".into(), term: 1, seq: 7, check: "checked".into() };
        for store in [&next, &peer] { replace_marked(store, mark.clone(), rows.clone()).unwrap(); }
        keep_merges(&next, "lab", vec![row("usr_you", "b", 5, "Reaped")]).unwrap();
        take_over(&next, &MainMark { setup: "lab".into(), term: 2, seq: 7, ready: true, check: String::new() }, None).unwrap();
        let main = read_main(&next).unwrap();
        let steps = next.steps_since("checked").unwrap().unwrap();
        assert_eq!((main.position(), steps.len(), &steps[0]["at"]), ((2, 8), 1, &json!([2, 8])));
        assert_eq!(steps[0]["items"].as_array().unwrap().len(), 1, "only what it added");
        let diffs = [serde_json::from_value(steps[0].clone()).unwrap()];
        assert_eq!(take_steps(&peer, "lab", "next", &diffs).unwrap(), Took::In);
        assert_eq!(copy_rows(&peer).unwrap(), own_rows(&next).unwrap());
        assert_eq!(read_mark(&peer), Some(Mark { setup: "lab".into(), main: "next".into(), term: 2, seq: 8, check: main.check }));
        // The old one, back as a member, is where the others were.
        write_main(&peer, &MainMark { setup: "lab".into(), term: 1, seq: 7, ready: true, check: "checked".into() }).unwrap();
        let taken = take_steps(&peer, "lab", "next", &[Diff { check: "other".into(), ..Diff::default() }]).unwrap();
        assert!(matches!(taken, Took::Not(_)));
    }

    #[test]
    fn a_change_from_the_main_moves_an_item_between_queues_and_takes_one_out() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mark = |seq| Mark { setup: "lab".into(), main: "new".into(), term: 2, seq, check: String::new() };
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
        Row::new(owner, json!({"id":format!("wqi_{}", letter.repeat(20)),"owner":owner,"title":title,"status":"todo",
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
        write_main(&store, &MainMark { setup: "set".into(), term: 2, seq: 7, ready: true, check: String::new() }).unwrap();
        let was = read_main(&store).unwrap();
        step_down(&store, "set".into(), "key".into(), was.position()).unwrap();
        assert!(own_rows(&store).unwrap().is_empty());
        assert_eq!(copy_rows(&store).unwrap().len(), 3);
        assert_eq!(read_mark(&store), Some(Mark { setup: "set".into(), main: "key".into(), term: 2, seq: 7, check: was.check }));
        assert_eq!(read_main(&store), None);
    }

    #[test]
    fn what_a_main_kept_alone_goes_to_another_that_led_in_the_same_term() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        put_own(&store, vec![row("usr_you", "a", 9, "Edited alone"), row("usr_you", "b", 5, "Added alone")]);
        write_main(&store, &MainMark { setup: "lab".into(), term: 2, seq: 7, ready: true, check: String::new() }).unwrap();
        step_down(&store, "lab".into(), "own".into(), (2, 7)).unwrap();
        let theirs = Mark { setup: "lab".into(), main: "theirs".into(), term: 2, seq: 8, check: "theirs".into() };
        let changed = [Diff { check: "theirs".into(), ..Diff::default() }];
        assert!(matches!(take_steps(&store, "lab", "theirs", &changed).unwrap(), Took::Not(_)), "nothing of its own leads there");
        replace_marked(&store, theirs.clone(), vec![row("usr_you", "a", 3, "Before"), row("usr_you", "c", 6, "Theirs")]).unwrap();
        assert_eq!(titles(&pending_merges(&store, "lab").unwrap()), [("usr_you".into(), "Added alone".into()), ("usr_you".into(), "Edited alone".into())]);
        // The same main's next whole queue has them, and lacks one: the main is asked about that, too.
        replace_marked(&store, Mark { seq: 9, check: "later".into(), ..theirs }, vec![row("usr_you", "a", 9, "Edited alone"), row("usr_you", "b", 5, "Added alone")]).unwrap();
        assert_eq!(titles(&pending_merges(&store, "lab").unwrap()), [("usr_you".into(), "Theirs".into())]);
    }

    /// The main's database was put back to an earlier day: a copy that went on from there takes the main's
    /// queue, and what it has of later goes to the main, whether the main went on by itself or not.
    #[test]
    fn a_main_put_back_to_an_earlier_day_gets_what_a_copy_has_of_later() {
        for went_on_first in [false, true] {
            let (home, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let (main, copy) = (Store::new(home.path()), Store::new(other.path()));
            write_main(&main, &MainMark { setup: "lab".into(), term: 3, seq: 100, ready: true, check: String::new() }).unwrap();
            put_own(&main, vec![row("usr_you", "a", 1, "Sow"), row("usr_you", "b", 1, "Reap")]);
            let earlier = read_main(&main).unwrap();
            let copied = Mark { setup: "lab".into(), main: "main".into(), term: 3, seq: earlier.seq, check: earlier.check.clone() };
            replace_marked(&copy, copied.clone(), own_rows(&main).unwrap()).unwrap();
            // Twenty changes that only the copy has now.
            let mut check = earlier.check.clone();
            for n in 0..20u64 {
                let was = copy.view().unwrap().items(&Place::Copy);
                let mut now = own_rows(&copy).unwrap();
                now.extend(copy_rows(&copy).unwrap());
                let id = |letter: &str| row("usr_you", letter, 0, "").id().unwrap().to_owned();
                now.retain(|row| row.id() != Some(&id("a")) && row.id() != Some(&id("c")));
                now.extend([row("usr_you", "a", 10 + n, &format!("Sown {n}")), row("usr_you", "c", 10 + n, "Rest")]);
                let items = Arc::new(now.iter().map(|row| Arc::new(store::Item::read(&row.owner, &row.item).unwrap())).collect::<Vec<_>>());
                let seq = earlier.seq + n;
                let diff = steps::between(&was, &items, &Default::default(), &check, (3, seq), (3, seq + 1)).unwrap();
                check = diff.check.clone();
                assert_eq!(take_steps(&copy, "lab", "main", &[diff]).unwrap(), Took::In);
            }
            if went_on_first { merge_own(&main, vec![row("usr_you", "b", 50, "Reaped")]).unwrap(); }
            let now = read_main(&main).unwrap();
            assert!(changes_since(&main, "lab", &check).unwrap().is_none(), "the main can't know it");
            // An answer to where the copy was before that comes late says nothing, and one that asks for a
            // change to be held is answered. Where the main says it is there now, the copy asks.
            for late in [Said::Whole("before".into()), Said::Hold] {
                assert_eq!(as_it_is(&copy, "lab", "main", &earlier.check, &late).unwrap(), Some(Took::In));
            }
            assert_eq!(as_it_is(&copy, "lab", "main", &earlier.check, &Said::At).unwrap(), Some(Took::Not(check.clone())));
            assert!(replaces(&copy, "lab", &now.check, &check).unwrap());
            assert_eq!(as_it_is(&copy, "lab", "main", &now.check, &Said::Whole(check.clone())).unwrap(), None);
            replace_marked(&copy, Mark { seq: now.seq, check: now.check.clone(), ..copied }, own_rows(&main).unwrap()).unwrap();
            assert_eq!(copy.copy_items().unwrap().iter().filter(|item| item.title == "Sown 19" || item.title == "Rest").count(), 2, "never gone from its list");
            merge_own(&main, merges_for_main(&copy, "lab").unwrap()).unwrap();
            let (steps, _) = changes_since(&main, "lab", &now.check).unwrap().unwrap();
            let diffs: Vec<Diff> = steps.into_iter().map(|step| serde_json::from_value(step).unwrap()).collect();
            assert_eq!(take_steps(&copy, "lab", "main", &diffs).unwrap(), Took::In);
            let all = [("usr_you".into(), if went_on_first { "Reaped" } else { "Reap" }.into()), ("usr_you".into(), "Rest".into()), ("usr_you".into(), "Sown 19".into())];
            assert_eq!(titles(&own_rows(&main).unwrap()), all);
            assert_eq!(copy_rows(&copy).unwrap(), own_rows(&main).unwrap());
            assert!(pending_merges(&copy, "lab").unwrap().is_empty());
        }
    }

    /// A main that was put back gives the numbers after that day once more: of two items with the same
    /// one, the one made first keeps it, whichever of them comes in.
    #[test]
    fn of_two_items_with_a_number_the_one_made_first_keeps_it() {
        let numbered = |letter: &str, at: u64, number: u64| { let mut row = row("usr_you", letter, at, letter); row.item["number"] = number.into(); row };
        let (first, later, alone) = (numbered("a", 5, 3), numbered("b", 9, 3), numbered("c", 7, 4));
        for (here, comes) in [(&first, &later), (&later, &first)] {
            let home = tempfile::tempdir().unwrap();
            let store = Store::new(home.path());
            put_own(&store, vec![here.clone(), alone.clone()]);
            merge_own(&store, vec![comes.clone()]).unwrap();
            let rows = own_rows(&store).unwrap();
            assert_eq!([&rows[0], &rows[2]], [&first, &alone]);
            assert!(rows[1].item.get("number").is_none(), "{}", rows[1].item);
            assert_eq!(rows[1].item["notes"].as_array().unwrap().len(), 1);
            // The same again, as the computer that has it asks until it's told: nothing more changes.
            merge_own(&store, vec![comes.clone()]).unwrap();
            assert_eq!(own_rows(&store).unwrap(), rows);
        }
    }

    use super::super::{CatchUp, Holds};

    fn holds(at: (u64, u64), check: &str) -> Holds {
        Holds { at, check: check.into() }
    }

    fn deliver(catching: &mut CatchUp, at: (u64, u64), rows: Vec<Row>, check: &str) {
        catching.receive(Replica::new(at, rows).unwrap(), check.into());
        catching.giver = None;
    }

    #[test]
    fn an_edit_keeps_another_writers_confirmed_title_after_equal_count_takeover() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let next = Store::new(a.path());
        let peer = Store::new(b.path());
        let old = Mark { setup: "lab".into(), main: "lost".into(), term: 1, seq: 7, check: String::new() };
        let stale = row("usr_you", "a", 8, "Stale");
        let confirmed = row("usr_you", "a", 9, "Confirmed");
        replace_marked(&next, old.clone(), vec![stale]).unwrap();
        replace_marked(&peer, old, vec![confirmed]).unwrap();
        let own = held(&next, "lab").unwrap().map(|(at, check)| holds(at, &check)).unwrap();
        let other = held(&peer, "lab").unwrap().map(|(at, check)| holds(at, &check)).unwrap();
        assert_eq!(own.at, other.at);
        assert_ne!(own.check, other.check);
        let key = [2; 32];
        let mut catching = CatchUp::new("lab", 2);
        catching.answers.insert(key, other.clone());
        assert_eq!(catching.next_giver(&own), Some(key));
        deliver(&mut catching, other.at, copy_rows(&peer).unwrap(), &other.check);
        assert_eq!(catching.next_giver(&own), None);
        take_over(&next, &MainMark { setup: "lab".into(), term: 2, seq: 0, ready: true, check: String::new() }, catching.given).unwrap();
        // The next main accepts an unrelated priority edit before its first whole copy arrives.
        let mut edit = own_rows(&next).unwrap();
        edit[0].item["updated"]["at"] = json!(10);
        edit[0].item["priority"] = json!("high");
        put_own(&next, edit);
        let whole = own_rows(&next).unwrap();
        let later = newer_than(copy_rows(&peer).unwrap(), &whole);
        keep_merges(&peer, "lab", later).unwrap();
        replace_marked(&peer, Mark { setup: "lab".into(), main: "new".into(), term: 2, seq: 2, check: String::new() }, whole).unwrap();
        merge_own(&next, pending_merges(&peer, "lab").unwrap()).unwrap();
        assert_eq!(own_rows(&next).unwrap()[0].item["title"], "Confirmed");
    }

    /// A new main took the queue over from its own older copy when the furthest one took longer than
    /// half a minute to arrive.
    #[test]
    fn a_long_copy_on_a_slow_line_is_waited_for() {
        let mut catching = CatchUp::new("lab", 2);
        catching.answers.insert([2; 32], holds((1, 7), "theirs"));
        assert_eq!(catching.next_giver(&holds((1, 6), "own")), Some([2; 32]));
        let mut now = catching.giver.unwrap().1;
        for page in 0..200 {
            now += std::time::Duration::from_secs(29);
            assert!(catching.waits(now), "page {page}");
            let rows = vec![row("usr_you", &format!("wqi_{page}"), 9, "Theirs")];
            assert_eq!(catching.page(now, [2; 32], &holds((1, 7), "theirs"), page, 200, rows).map(|rows| rows.len()), (page == 199).then_some(200));
        }
        assert!(!catching.waits(now + std::time::Duration::from_secs(30)), "one that stopped sending isn't");
    }

    #[test]
    fn a_failed_takeover_reuses_the_complete_copy_once_it_can_be_saved() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let key = [2; 32];
        let mut catching = CatchUp::new("lab", 2);
        catching.answers.insert(key, holds((1, 7), "theirs"));
        assert_eq!(catching.next_giver(&holds((1, 7), "own")), Some(key));
        deliver(&mut catching, (1, 7), vec![row("usr_you", "a", 9, "Confirmed")], "theirs");
        let now = tokio::time::Instant::now();
        let mark = MainMark { setup: "lab".into(), term: 2, seq: 0, ready: true, check: String::new() };
        store.put_state(state::COPY, &json!("not a mark")).unwrap();
        let mut attempt = |at| -> Result<_, std::time::Duration> {
            let input = catching.begin_takeover(at)?;
            Ok(take_over(&store, &mark, input))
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

    /// Only what this computer lacks is asked for, once from each: a copy that's checked the same is
    /// the same, and one that didn't come or doesn't say its check covers no other.
    #[test]
    fn a_copy_is_asked_for_only_where_it_has_something_else() {
        let at = (2, 7);
        let mut catching = CatchUp::new("lab", 3);
        catching.answers.extend([([1; 32], holds(at, "same")), ([2; 32], holds((2, 6), "older")), ([3; 32], holds(at, "same"))]);
        assert_eq!(catching.next_giver(&holds(at, "same")), None);
        assert_eq!(catching.next_giver(&holds((1, 9), "own")), Some([1; 32]));
        catching.giver = None; // timed out without delivering
        assert_eq!(catching.next_giver(&holds((1, 9), "own")), Some([3; 32]));
        deliver(&mut catching, at, vec![row("usr_you", "a", 9, "Same")], "same");
        catching.answers.extend([([4; 32], holds(at, "same")), ([5; 32], holds(at, "")), ([6; 32], holds(at, "other"))]);
        assert_eq!(catching.next_giver(&holds((1, 9), "own")), Some([5; 32]));
        assert_eq!(catching.next_giver(&holds((1, 9), "own")), Some([6; 32]));
        assert_eq!(catching.next_giver(&holds((1, 9), "own")), None);
        assert_eq!(CatchUp::new("lab", 3).next_giver(&holds((0, 0), "")), None);
    }

    #[test]
    fn every_peer_tied_for_furthest_contributes_its_latest_items() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mut catching = CatchUp::new("lab", 3);
        let at = (2, 7);
        catching.answers.extend([([1; 32], holds(at, "one")), ([2; 32], holds(at, "two")), ([3; 32], holds((2, 6), "older"))]);
        while let Some(giver) = catching.next_giver(&holds((1, 9), "own")) {
            let rows = match giver[0] {
                1 => vec![row("usr_you", "a", 3, "First"), row("usr_you", "b", 1, "Old")],
                2 => vec![row("usr_you", "a", 1, "Old"), row("usr_you", "b", 4, "Second")],
                _ => panic!("an older copy could bring back deleted items"),
            };
            deliver(&mut catching, at, rows, ["", "one", "two"][giver[0] as usize]);
        }
        take_over(&store, &MainMark { setup: "lab".into(), term: 3, seq: 0, ready: true, check: String::new() }, catching.given).unwrap();
        assert_eq!(titles(&own_rows(&store).unwrap()), [("usr_you".into(), "First".into()), ("usr_you".into(), "Second".into())]);
    }

    #[test]
    fn a_confirmed_later_row_is_held_until_the_new_main_copies_it_back() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let later = row("usr_you", "a", 9, "Confirmed later");
        let mark = Mark { setup: "lab".into(), main: "new".into(), term: 2, seq: 1, check: String::new() };
        replace(&store, Place::Copy, vec![later.clone()]).unwrap();
        store.put_state(state::COPY, &Mark { setup: "lab".into(), main: "old".into(), term: 1, seq: 10, check: String::new() }).unwrap();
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
