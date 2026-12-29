//! What this computer keeps of the queue: its database (`kuvo_store::work_queue`), and all of it a
//! list needs as one view in memory, shared by every reader and replaced after each change.
//!
//! A change is all it saves, or none of it (`Store::change`): its items, what became of the call
//! that made it, and the main's count of it go to disk together, and only then into the view.

use super::{
    copies::{older, reconcile, files::{MainMark, Mark, Row}, steps::{self, Diff}, waiting::{self, Waiting}},
    items::has_deleted_receipt,
    store::{self, Error, Item, Items, Store},
};
use kuvo_store::{
    format::Fields,
    work_queue::{self as tables, COPY, Database, Fence, Made, OWN, Receipt, Tables, change, state},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError, RwLock, Weak, atomic::{AtomicBool, Ordering}},
};

/// Whose items they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// This computer's own: on the main, the whole queue.
    Own,
    /// The copy of the main's.
    Copy,
    /// Changed here under an earlier main of this setup, and not in the new main's copy yet.
    Merge(String),
}

const MERGE: &str = "merge:";

impl Place {
    fn name(&self) -> String {
        match self {
            Self::Own => OWN.into(),
            Self::Copy => COPY.into(),
            Self::Merge(setup) => format!("{MERGE}{setup}"),
        }
    }
}

/// The queue as last saved.
#[derive(Clone, Default)]
pub(super) struct View {
    own: Items,
    copy: Items,
    merges: BTreeMap<String, Items>,
    states: BTreeMap<String, Arc<Value>>,
    waiting: Arc<Vec<Waiting>>,
    /// Another one each time it's known what became of an item added under a temporary ID.
    outcomes: Arc<u8>,
}

/// What a list shows of the queue, to tell whether that changed. (Lists are named without being
/// held: an allocation stays while it's named, so its address isn't another's.)
pub(super) struct Shown {
    items: Vec<(Option<String>, Weak<Vec<Arc<Item>>>)>,
    waiting: Weak<Vec<Waiting>>,
    outcomes: Arc<u8>,
    states: Vec<(String, Arc<Value>)>,
    /// The setup and the main the copy is of.
    copied: Option<(Value, Value)>,
}

impl PartialEq for Shown {
    fn eq(&self, other: &Self) -> bool {
        self.items.len() == other.items.len()
            && self.items.iter().zip(&other.items).all(|(mine, theirs)| mine.0 == theirs.0 && Weak::ptr_eq(&mine.1, &theirs.1))
            && Weak::ptr_eq(&self.waiting, &other.waiting) && Arc::ptr_eq(&self.outcomes, &other.outcomes)
            && self.states == other.states && self.copied == other.copied
    }
}

impl View {
    pub fn shown(&self) -> Shown {
        let merges = self.merges.iter().map(|(setup, items)| (Some(setup.clone()), Arc::downgrade(items)));
        let shows = |name: &str| name.starts_with(state::PEER)
            || [state::MOVED, state::TAKEN, state::LABELS, state::GITHUB, state::OPENED, state::KEPT].contains(&name);
        Shown {
            items: [(None, Arc::downgrade(&self.own)), (None, Arc::downgrade(&self.copy))].into_iter().chain(merges).collect(),
            waiting: Arc::downgrade(&self.waiting),
            outcomes: self.outcomes.clone(),
            states: self.states.iter().filter(|(name, _)| shows(name)).map(|(name, kept)| (name.clone(), kept.clone())).collect(),
            copied: self.states.get(state::COPY).map(|mark| (mark["setup"].clone(), mark["main"].clone())),
        }
    }

    /// The items that are here in any place.
    pub fn listed(&self) -> HashSet<String> {
        [&self.own, &self.copy].into_iter().chain(self.merges.values()).flat_map(|items| items.iter()).map(|item| item.id.clone()).collect()
    }

    /// In their queues' order, and in each by ID.
    pub fn items(&self, place: &Place) -> Items {
        match place {
            Place::Own => self.own.clone(),
            Place::Copy => self.copy.clone(),
            Place::Merge(setup) => self.merges.get(setup).cloned().unwrap_or_default(),
        }
    }

    pub fn state<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Error> {
        self.states.get(name).map(|kept| T::deserialize(&**kept).map_err(|error| io::Error::other(error).into())).transpose()
    }

    /// The records whose names begin with `prefix`, each with the rest of its name.
    pub fn states<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a Arc<Value>)> {
        self.states.range(prefix.to_owned()..).map_while(move |(name, kept)| Some((name.strip_prefix(prefix)?, kept)))
    }

    /// The changes made here for the main, oldest first.
    pub fn waiting(&self) -> &Arc<Vec<Waiting>> {
        &self.waiting
    }

    fn load(tables: &Tables<'_>) -> Result<Self, Error> {
        let mut view = Self {
            own: items_of(tables, &Place::Own)?,
            copy: items_of(tables, &Place::Copy)?,
            states: tables.states()?.into_iter().map(|(name, kept)| (name, Arc::new(kept))).collect(),
            ..Self::default()
        };
        for name in tables.other_places()? {
            if let Some(setup) = name.strip_prefix(MERGE) {
                view.merges.insert(setup.into(), items_of(tables, &Place::Merge(setup.into()))?);
            }
        }
        let waiting = tables.changes(change::TO_MAIN)?.into_iter().map(|(id, kept)| waiting_of(&id, kept)).collect::<Result<_, _>>()?;
        view.set_waiting(waiting);
        Ok(view)
    }

    fn set_waiting(&mut self, mut all: Vec<Waiting>) {
        all.sort_by(|left, right| (left.at, &left.id).cmp(&(right.at, &right.id)));
        self.waiting = Arc::new(all);
    }

    fn apply(&mut self, step: &Step) -> Result<(), Error> {
        match step {
            Step::Items { place, put, gone } => {
                let kept = match place {
                    Place::Own => &mut self.own,
                    Place::Copy => &mut self.copy,
                    Place::Merge(setup) => self.merges.entry(setup.clone()).or_default(),
                };
                let touched: HashSet<&str> = put.iter().map(|item| item.id.as_str()).chain(gone.iter().map(String::as_str)).collect();
                let mut all: Vec<_> = kept.iter().filter(|item| !touched.contains(item.id.as_str())).cloned().collect();
                all.extend(put.iter().cloned());
                all.sort_by(|a, b| (&a.owner, &a.id).cmp(&(&b.owner, &b.id)));
                *kept = Arc::new(all);
            }
            Step::State { name, value: Some(value) } => {
                self.states.insert(name.clone(), value.clone());
            }
            Step::State { name, value: None } => {
                self.states.remove(name);
            }
            Step::Change { kind: change::TO_MAIN, id, value } => {
                let mut all = self.waiting.to_vec();
                all.retain(|entry| entry.id != *id);
                if let Some(value) = value {
                    all.push(waiting_of(id, value.clone())?);
                }
                self.set_waiting(all);
            }
            Step::Change { kind: change::OUTCOME, .. } => self.outcomes = Arc::new(0),
            Step::Change { .. } | Step::Fence { .. } | Step::Receipt { .. } | Step::Made { .. } | Step::MadeBefore(_) | Step::Counted { .. } | Step::ActsUntil(_) | Step::AnswersBefore(_) => {}
        }
        Ok(())
    }
}

fn items_of(tables: &Tables<'_>, place: &Place) -> Result<Items, Error> {
    let mut items = Vec::new();
    tables.visit_items(&place.name(), |_, row| {
        if let Some(item) = Item::from_row(&row.owner, row.json) {
            items.push(Arc::new(shown_at(place, item)));
        }
    })?;
    items.sort_unstable_by(|a, b| (&a.owner, &a.id).cmp(&(&b.owner, &b.id)));
    Ok(Arc::new(items))
}

/// What saves these items in a place that has `kept`: what others asked for in them, and those that
/// aren't there as they are already. Every item goes through here, so none is kept with what an
/// earlier version kept in it.
fn items_steps(view: &View, place: Place, put: Vec<Row>, gone: Vec<String>) -> Result<Vec<Step>, Error> {
    let kept = view.items(&place);
    let put: Vec<_> = put.into_iter().map(older::read).collect();
    let now = kuvo_store::now_ms();
    let mut steps: Vec<_> = put.iter().flat_map(|row| {
        row.made.iter().map(|id| Step::Made { id: id.clone(), made: Made { item: row.id().unwrap_or_default().into(), answer: None, at: now } })
    }).collect();
    let found = |row: &Row| kept.binary_search_by(|item| (item.owner.as_str(), item.id.as_str()).cmp(&(&row.owner, row.id().unwrap_or_default())))
        .ok().map(|at| &kept[at]);
    let same = |row: &Row| found(row).is_some_and(|item| row.item == item.row());
    let put = put.into_iter().filter(|row| !same(row)).map(|row| {
        Item::read(&row.owner, &row.item).filter(|_| store::owner_id(&row.owner)).map(|mut item| {
            // Follow the same hold across promotion and demotion. The remote
            // timestamp identifies the choice. Only local time orders turns.
            for link in &item.sessions {
                let Some(session) = link["session"].as_str() else { continue };
                let Some(at) = link["held"].as_i64() else { continue };
                let seen = [&view.copy, &view.own, &kept].into_iter().filter_map(|items| {
                    let index = items.binary_search_by(|old|
                        (&old.owner, &old.id).cmp(&(&item.owner, &item.id))).ok()?;
                    let old = &items[index];
                    old.sessions.iter().any(|prior| prior["session"] == session && prior["held"] == at)
                        .then(|| old.hold_seen(session))
                }).min().unwrap_or(now);
                item.seen_holds.push((session.into(), seen));
            }
            Arc::new(shown_at(&place, item))
        })
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid saved Work Queue row"))
    }).collect::<Result<Vec<_>, _>>()?;
    if !put.is_empty() || !gone.is_empty() {
        steps.push(Step::Items { place, put, gone });
    }
    Ok(steps)
}

fn shown_at(place: &Place, mut item: Item) -> Item {
    Arc::make_mut(&mut item.saved).pack();
    item.on_main = *place != Place::Own;
    item
}

fn waiting_of(id: &str, kept: Value) -> Result<Waiting, Error> {
    let entry: Waiting = serde_json::from_value(kept).map_err(io::Error::other)?;
    if entry.id != id {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Waiting Work Queue change has the wrong ID").into());
    }
    Ok(entry)
}

/// One thing a change saves.
enum Step {
    Items { place: Place, put: Vec<Arc<Item>>, gone: Vec<String> },
    State { name: String, value: Option<Arc<Value>> },
    Change { kind: &'static str, id: String, value: Option<Value> },
    Fence { kind: Fence, id: String, value: Value },
    Receipt { kind: &'static str, id: String, receipt: Option<Receipt> },
    Made { id: String, made: Made },
    MadeBefore(i64),
    /// A change of the main's queue, for the computers that lack it: from this check on.
    Counted { before: String, diff: Diff },
    ActsUntil(i64),
    AnswersBefore(i64),
}

impl Step {
    fn save(&self, tables: &Tables<'_>) -> Result<(), tables::Error> {
        match self {
            Self::Items { place, put, gone } => {
                let place = place.name();
                for id in gone {
                    tables.remove_item(&place, id)?;
                }
                for item in put {
                    tables.put_item(&place, &item.owner, &item.saved.whole())?;
                }
                Ok(())
            }
            Self::State { name, value: Some(value) } => tables.put_state(name, value),
            Self::State { name, value: None } => tables.remove_state(name),
            Self::Change { kind, id, value: Some(value) } => tables.put_change(kind, id, value),
            Self::Change { kind, id, value: None } => tables.remove_change(kind, id),
            Self::Fence { kind, id, value } => tables.put_fence(*kind, id, value),
            Self::Receipt { kind, id, receipt: Some(receipt) } => tables.put_receipt(kind, id, receipt),
            Self::Receipt { kind, id, receipt: None } => tables.remove_receipt(kind, id),
            Self::Made { id, made } => tables.put_made(id, made),
            Self::MadeBefore(at) => {
                tables.remove_receipts_before(ADDED, *at)?;
                tables.remove_made_before(*at)
            }
            Self::Counted { before, diff } => {
                let mut kept = Cow::Borrowed(diff);
                if diff.gone().next().is_some() {
                    // (What's deleted for good isn't written once more, unless an earlier change needs it.)
                    let needed = tables.steps_need()?;
                    for id in diff.gone().filter(|id| !needed.contains(*id)) { kept.to_mut().forget(id); }
                }
                tables.put_step(before, &diff.check, &kept.kept().map_err(io::Error::other)?)
            }
            Self::ActsUntil(now) => tables.remove_receipts_before(ACT, *now),
            Self::AnswersBefore(at) => tables.let_answers_go(TOOL, *at),
        }
    }

    /// Whether what follows the queue has to look again. (No list shows a receipt.)
    fn told(&self) -> bool {
        !matches!(self, Self::Receipt { .. } | Self::Made { .. } | Self::MadeBefore(_) | Self::Counted { .. } | Self::Fence { .. } | Self::ActsUntil(_) | Self::AnswersBefore(_))
    }
}

/// Whether this database is the one the receipt beside it is of.
fn kept_step(missing: bool) -> Step {
    let value = if missing { serde_json::json!({"missing":true}) } else { serde_json::json!({}) };
    Step::State { name: state::KEPT.into(), value: Some(Arc::new(value)) }
}

/// An agent's call of a queue tool.
pub(super) const TOOL: &str = "tool";
/// A request another computer sent here to be made. Kept while it can still come again: one sent
/// longer ago is refused by its own time.
pub(super) const ACT: &str = "act";
/// An item the app added, by the item's ID, which its request names: kept as long as `Made`.
pub(super) const ADDED: &str = "added";

pub(super) struct Saved {
    database: Arc<Database>,
    view: RwLock<Option<Arc<View>>>,
    /// The database was here and isn't any more: what's read is empty, and says nothing of the list.
    missing: AtomicBool,
    /// Changes go to disk, and then into the view, one after another.
    saving: Mutex<()>,
    removing_labels: tokio::sync::Mutex<()>,
}

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<Saved>>>> = LazyLock::new(Default::default);

/// Beside the database once there was one: it tells one that went missing from one that never was.
const RECEIPT: &str = "queue.kept";

/// The change this thread is putting together.
struct Making {
    root: PathBuf,
    /// The queue with what it changed so far.
    view: View,
    steps: Vec<Step>,
    once_saved: Vec<Box<dyn FnOnce()>>,
}

thread_local! {
    static MAKING: RefCell<Option<Making>> = const { RefCell::new(None) };
}

impl Saved {
    /// The same one for every store of `root` in this program.
    pub fn of(root: &Path) -> Arc<Self> {
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(saved) = open.get(root).and_then(Weak::upgrade) {
            return saved;
        }
        open.retain(|_, saved| saved.strong_count() > 0);
        let saved = Arc::new(Self {
            database: Database::at(root.join("queue.db")),
            view: RwLock::new(None),
            missing: AtomicBool::new(false),
            saving: Mutex::new(()),
            removing_labels: Default::default(),
        });
        open.insert(root.into(), Arc::downgrade(&saved));
        saved
    }

    /// Reads it from disk the first time, and again after a read that failed: never an empty queue
    /// in place of one that can't be read.
    fn view(&self) -> Result<Arc<View>, Error> {
        let kept = || self.view.read().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(view) = kept() {
            return Ok(view);
        }
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(view) = kept() {
            return Ok(view);
        }
        let mut view = self.database.read(View::load)?;
        self.compare(&mut view)?;
        let view = Arc::new(view);
        *self.view.write().unwrap_or_else(PoisonError::into_inner) = Some(view.clone());
        Ok(view)
    }

    /// Whether the list went missing, and no other computer gave it back yet (`commit`).
    pub(super) fn missing(&self) -> bool {
        self.missing.load(Ordering::Acquire)
    }

    /// Compares the database with its receipt, as it's first read. An empty one that isn't what the
    /// receipt is of is a new one in place of what was here, also after a restart.
    fn compare(&self, view: &mut View) -> Result<(), Error> {
        let root = self.database.folder();
        let receipt = root.join(RECEIPT);
        let had = receipt.try_exists()?;
        let kept = view.states.get(state::KEPT);
        let missing = had && kept.map_or_else(
            || view.own.is_empty() && !view.states.contains_key(state::MAIN) && !view.states.contains_key(state::COPY),
            |kept| kept["missing"] == true);
        let says = kept.is_some_and(|kept| (kept["missing"] == true) == missing);
        if missing {
            eprintln!("Work Queue: queue.db was in {} and is missing. Waiting for another copy or a confirmed recovery.", root.display());
            self.missing.store(true, Ordering::Release);
        }
        // (Where it can't be saved now, the list is as readable as before. The next start does it.)
        let saved = (|| {
            if !says {
                let step = kept_step(missing);
                self.database.write(|tables| step.save(tables))?;
                view.apply(&step)?;
            }
            if !had { kuvo_store::files::write_atomic(&receipt, b"1")?; }
            Ok::<_, Error>(())
        })();
        if let Err(error) = saved { eprintln!("Work Queue: {RECEIPT} wasn't saved: {error}"); }
        Ok(())
    }

    /// With the queue turn held. Never erase a restored list, including a
    /// backup put back since this process saw the missing database.
    /// A preview and a confirmation both check eligibility from disk.
    pub(super) fn start_empty(&self, confirm: bool) -> Result<bool, Error> {
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let mut view = self.database.read(View::load)?;
        if !self.missing() || !view.own.is_empty() || !view.copy.is_empty() || !view.waiting.is_empty()
            || !view.merges.is_empty() || !view.states.get(state::KEPT).is_some_and(|mark| mark["missing"] == true)
        {
            return Ok(false);
        }
        if !confirm {
            return Ok(true);
        }
        let step = kept_step(false);
        view.apply(&step)?;
        self.database.write(|tables| step.save(tables))?;
        *self.view.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(view));
        self.missing.store(false, Ordering::Release);
        store::notify_readers();
        Ok(true)
    }

    fn commit(&self, mut steps: Vec<Step>) -> Result<(), Error> {
        let before = self.view()?;
        let _saving = self.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let before = self.view.read().unwrap_or_else(PoisonError::into_inner).clone().unwrap_or(before);
        let mut view = (*before).clone();
        for step in &steps {
            view.apply(step)?;
        }
        // A receipt can remove a row without a new copy arriving. Older row
        // normalization can also change a copy on opening. Neither operation
        // has a sender's check for the resulting rows.
        if steps.iter().rev().find_map(|step| match step {
            Step::State { name, .. } if name == state::COPY => Some(false),
            Step::Items { place: Place::Copy, .. } => Some(true),
            _ => None,
        }) == Some(true) && let Some(mut mark) = view.state::<Mark>(state::COPY)?.filter(|m| !m.check.is_empty()) {
            mark.check.clear();
            let value = serde_json::to_value(mark).map_err(io::Error::other)?;
            let invalidate = Step::State { name: state::COPY.into(), value: Some(Arc::new(value)) };
            view.apply(&invalidate)?;
            steps.push(invalidate);
        }
        for step in counted(&before, &view, &steps, |id| Ok(self.database.read(|tables| tables.made(id))?.is_some()))? {
            view.apply(&step)?;
            steps.push(step);
        }
        // The main's list, or the one another computer gave this one as the main.
        let given = self.missing() && (view.states.contains_key(state::COPY)
            || view.state::<MainMark>(state::MAIN)?.is_some_and(|mark| mark.ready));
        if given {
            let step = kept_step(false);
            view.apply(&step)?;
            steps.push(step);
        }
        self.database.write(|tables| steps.iter().try_for_each(|step| step.save(tables)))?;
        if given { self.missing.store(false, Ordering::Release); }
        *self.view.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(view));
        if steps.iter().any(Step::told) {
            store::notify_readers();
        }
        if steps.iter().any(|step| matches!(step, Step::State { name, .. } if name == state::NUMBERS)) {
            kuvo_store::work_queue::notify_numbers();
        }
        Ok(())
    }
}

/// A change of the main's own items is counted with it, and kept for the computers that lack it: what
/// it changed, and what others asked for by it that isn't `known` yet. So is another computer taking
/// the queue over, from what the others hold: its copy, or its own from before.
fn counted(before: &View, after: &View, steps: &[Step], known: impl Fn(&str) -> Result<bool, Error>) -> Result<Vec<Step>, Error> {
    let changes = steps.iter().any(|step| matches!(step, Step::Items { place: Place::Own, .. } | Step::Made { .. } | Step::Fence { kind: Fence::Deleted, .. }));
    let marks = steps.iter().any(|step| matches!(step, Step::State { name, .. } if name == state::MAIN));
    if !changes && !marks {
        return Ok(Vec::new());
    }
    let Some(mut mark) = after.state::<MainMark>(state::MAIN)?.filter(|mark| mark.ready) else {
        return Ok(Vec::new());
    };
    let was = before.state::<MainMark>(state::MAIN)?.filter(|was| was.setup == mark.setup);
    let copy = before.state::<Mark>(state::COPY)?.filter(|copy| copy.setup == mark.setup);
    let from = match (was, copy) {
        (Some(was), _) if was.ready && was.term == mark.term => Some((&before.own, was.position(), was.checked(&before.own))),
        (_, Some(copy)) => Some((&before.copy, copy.position(), copy.checked(&before.copy))),
        (Some(was), None) => Some((&before.own, was.position(), was.checked(&before.own))),
        (None, None) => None,
    };
    let mark_of = |mark: &MainMark| -> Result<Step, Error> {
        Ok(Step::State { name: state::MAIN.into(), value: Some(Arc::new(serde_json::to_value(mark).map_err(io::Error::other)?)) })
    };
    let Some((items, position, check)) = from else {
        // The first of its setup: no one follows it yet.
        mark.check = steps::check_of(&after.own, mark.position());
        return Ok(vec![mark_of(&mark)?]);
    };
    let mut made = BTreeMap::<String, Vec<String>>::new();
    for step in steps {
        // A permanent removal is distinct from an item moving away. A reserved receipt in
        // the checked part survives even a beta 104 computer relaying the change.
        if let Step::Fence { kind: Fence::Deleted, id, value } = step {
            let at = value["at"].as_f64().unwrap_or_default() as i64;
            made.entry(id.clone()).or_default().push(steps::deletion(id, at));
        }
        if let Step::Made { id, made: Made { item, .. } } = step
            && !known(id)? && !made.get(item).is_some_and(|all| all.contains(id))
        {
            made.entry(item.clone()).or_default().push(id.clone());
        }
    }
    // (A new main counts on past every place the others are at in its term.)
    let at = (mark.term, mark.seq.max(position.1) + 1);
    let Some(diff) = steps::between(items, &after.own, &made, &check, position, at) else {
        return Ok(Vec::new());
    };
    (mark.seq, mark.check) = (at.1, diff.check.clone());
    Ok(vec![mark_of(&mark)?, Step::Counted { before: check, diff }])
}

/// Puts the thread's change back as it was where a part of it fails or panics.
struct Undo {
    before: Option<(View, usize, usize)>,
    done: bool,
}

impl Drop for Undo {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        MAKING.with_borrow_mut(|making| match self.before.take() {
            Some((view, steps, once_saved)) => {
                if let Some(making) = making {
                    making.view = view;
                    making.steps.truncate(steps);
                    making.once_saved.truncate(once_saved);
                }
            }
            None => *making = None,
        });
    }
}

impl Store {
    /// All that `make` saves in this store is saved together once it answers, or none of it. What
    /// it reads here has what it changed so far. One within another is a part of it: its own
    /// failure takes back its part.
    ///
    /// (`make` runs on this thread to its end, so nothing else can end up in its change.)
    pub(super) fn change<T, E: From<Error>>(&self, make: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let within = MAKING.with_borrow(|making| making.as_ref().map(|making| {
            assert_eq!(making.root, self.root, "a change is of one queue");
            (making.view.clone(), making.steps.len(), making.once_saved.len())
        }));
        let outer = within.is_none();
        if outer {
            let view = (*self.view()?).clone();
            MAKING.set(Some(Making { root: self.root.clone(), view, steps: Vec::new(), once_saved: Vec::new() }));
        }
        let mut undo = Undo { before: within, done: false };
        let done = make()?;
        if outer {
            let made = MAKING.take().expect("this change");
            if !made.steps.is_empty() {
                self.saved.commit(made.steps)?;
            }
            made.once_saved.into_iter().for_each(|then| then());
        }
        undo.done = true;
        Ok(done)
    }

    /// Held while a label goes from the setup and then from the items. (It can wait for the setup, so
    /// it isn't the queue's turn, which no one waits with.)
    pub(super) async fn removing_labels(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.saved.removing_labels.lock().await
    }

    /// Runs `then` once this thread's change is saved, and never where it isn't: what a saved
    /// item no longer names goes only then.
    pub(super) fn once_saved(&self, then: impl FnOnce() + 'static) {
        let within = MAKING.with_borrow_mut(|making| match making {
            Some(making) => {
                making.once_saved.push(Box::new(then));
                None
            }
            None => Some(then),
        });
        if let Some(then) = within {
            then();
        }
    }

    fn step(&self, step: Step) -> Result<(), Error> {
        self.change(|| MAKING.with_borrow_mut(|making| {
            let making = making.as_mut().expect("within a change");
            making.view.apply(&step)?;
            making.steps.push(step);
            Ok(())
        }))
    }

    /// The last of this thread's own change that `found` picks, else what's saved.
    fn latest<T>(&self, found: impl Fn(&Step) -> Option<T>, saved: impl FnOnce(&Tables<'_>) -> Result<T, tables::Error>) -> Result<T, Error> {
        let made = MAKING.with_borrow(|making| {
            making.as_ref().filter(|making| making.root == self.root).and_then(|making| making.steps.iter().rev().find_map(&found))
        });
        match made {
            Some(made) => Ok(made),
            None => {
                self.check_ready()?;
                Ok(self.saved.database.read(saved)?)
            }
        }
    }

    pub(super) fn view(&self) -> Result<Arc<View>, Error> {
        let made = MAKING.with_borrow(|making| making.as_ref().filter(|making| making.root == self.root).map(|making| Arc::new(making.view.clone())));
        // (Told so at once while it's still being read for the first time, rather than each waiting its turn.)
        made.map_or_else(|| self.check_ready().and_then(|()| self.saved.view()), Ok)
    }

    /// Reads the queue for the first time.
    pub(super) fn open(&self) -> Result<(), Error> {
        let left = self.left_in_files();
        let view = self.saved.view()?;
        // A computer running beta 104 understood the removal and kept its receipt
        // with ordinary operations. Give it the same lifetime as a local deletion.
        let markers = self.saved.database.read(|tables| tables.deletion_markers())?;
        if !markers.is_empty() {
            let setup = view.state::<Mark>(state::COPY)?.map(|mark| mark.setup)
                .or(view.state::<MainMark>(state::MAIN)?.map(|mark| mark.setup));
            let fences: Vec<_> = markers.into_iter().filter_map(|(marker, id)| {
                let at = steps::deleted_at(&id, &marker)?;
                let value = serde_json::json!({"id":id,"setup":setup,"at":at});
                Some(Step::Fence { kind: Fence::Deleted, id, value })
            }).collect();
            if !fences.is_empty() { self.saved.commit(fences)?; }
        }
        let places = [Place::Own, Place::Copy].into_iter().chain(view.merges.keys().map(|setup| Place::Merge(setup.clone())));
        for place in places {
            let kept: Vec<_> = view.items(&place).iter().filter(|item| item.saved.kept_more())
                .map(|item| Row::new(item.owner.clone(), item.row())).collect();
            if !kept.is_empty() { self.saved.commit(items_steps(&view, place, kept, Vec::new())?)?; }
        }
        if left {
            eprintln!("Work Queue: the list an earlier version kept in files here was never moved into queue.db, so this computer starts with an empty one. The files in {} are as they were.", self.root.display());
        }
        Ok(())
    }

    /// Whether an earlier version's list is here in its files, and no database yet: nothing reads them.
    fn left_in_files(&self) -> bool {
        !self.root.join("queue.db").exists() && self.has_older_files()
    }

    /// Whether an earlier version kept a list here, in files.
    pub(super) fn has_older_files(&self) -> bool {
        ["queues", "copy"].iter().any(|folder| self.root.join(folder).is_dir())
    }

    /// Items put in a place, each instead of any of its ID there, and IDs taken out of it. (One that's
    /// there as it is already isn't saved again.) With each, what other computers asked for in it.
    pub(super) fn save_items(&self, place: Place, put: Vec<Row>, gone: Vec<String>) -> Result<(), Error> {
        let mut put = put;
        if place == Place::Own && !put.is_empty() {
            let own = self.view()?.items(&place);
            let now = kuvo_store::now_ms();
            for row in &mut put {
                let id = row.id().unwrap_or_default();
                let old = own.binary_search_by(|item| (item.owner.as_str(), item.id.as_str()).cmp(&(&row.owner, id)))
                    .ok().map(|index| &own[index])
                    .or_else(|| row.item.get("handedBy").and_then(|_| own.iter().find(|item| item.id == id)));
                if let Some(old) = old {
                    let old = old.row();
                    if row.item != old {
                        super::copies::reconcile::record(&old, &mut row.item, &self.computer, now);
                    }
                }
            }
        }
        self.adopt(place, put, gone)
    }

    /// A copy or a merge carries its own stamps. Receiving it isn't an edit.
    pub(super) fn adopt(&self, place: Place, put: Vec<Row>, gone: Vec<String>) -> Result<(), Error> {
        let setup = match &place {
            Place::Merge(setup) => Some(setup.clone()),
            _ => self.state::<Mark>(state::COPY)?.map(|mark| mark.setup),
        };
        self.adopt_rows(place, put, gone, Some(setup.as_deref())).map(drop)
    }

    /// The position still belongs to this delivery when a local receipt
    /// withholds a row. Its check and any steps leading to it no longer do.
    /// An empty check is the existing instruction to count the actual rows.
    /// `withholds`: the main can be told of what was removed for good. A copy of one that can't
    /// (beta 104) is what that main has: without a row of its, the copy would never be at its check,
    /// and the whole queue would come again for each change and each minute.
    pub(super) fn adopt_copy(&self, mut mark: Mark, put: Vec<Row>, gone: Vec<String>, withholds: bool) -> Result<bool, Error> {
        let removed = removed_files(&self.view()?.items(&Place::Copy), &put);
        self.change(|| {
            let store = self.clone();
            self.once_saved(move || for (id, removed, kept) in removed {
                if let Err(error) = super::attachments::remove(&store, &id, &removed, &kept) {
                    eprintln!("Work Queue: could not reclaim attachments removed on another computer: {error}");
                }
            });
            let exact = self.adopt_rows(Place::Copy, put, gone, withholds.then_some(Some(mark.setup.as_str())))?;
            if !exact { mark.check.clear(); }
            self.put_state(state::COPY, &mark)?;
            Ok(exact)
        })
    }

    /// `withholds`: rows removed for good in this setup are left out.
    fn adopt_rows(&self, place: Place, put: Vec<Row>, mut gone: Vec<String>, withholds: Option<Option<&str>>) -> Result<bool, Error> {
        let mut exact = true;
        // Copies, checked steps and pending returns can race a permanent
        // removal. Reject the ID even if the sender lost its own receipt.
        let put = if place == Place::Own || put.is_empty() {
            put
        } else {
            let mut live = Vec::with_capacity(put.len());
            for row in put {
                if let Some(id) = row.id() && let Some(setup) = withholds && has_deleted_receipt(self, setup, id)? {
                    exact = false;
                    gone.push(id.into());
                } else {
                    exact &= !row.item.as_object().is_some_and(older::kept_more);
                    live.push(row);
                }
            }
            live
        };
        let steps = items_steps(&*self.view()?, place, put, gone)?;
        self.change(|| {
            for step in steps {
                if let Step::Items { place: Place::Merge(setup), gone, .. } = &step {
                    for id in gone {
                        let key = format!("{setup} {id}");
                        if self.kept_change(change::MERGE_MADE, &key)?.is_some() {
                            self.remove_change(change::MERGE_MADE, &key)?;
                        }
                    }
                }
                match step {
                    Step::Made { id, made } => self.put_made(&id, made)?,
                    step => self.step(step)?,
                }
            }
            Ok(exact)
        })
    }

    pub(super) fn state<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Error> {
        self.view()?.state(name)
    }

    pub(super) fn fields(&self, name: &str) -> Result<Fields, Error> {
        Ok(self.state(name)?.unwrap_or_default())
    }

    pub(super) fn put_state(&self, name: &str, value: &impl Serialize) -> Result<(), Error> {
        let value = serde_json::to_value(value).map_err(io::Error::other)?;
        self.step(Step::State { name: name.into(), value: Some(Arc::new(value)) })
    }

    pub(super) fn remove_state(&self, name: &str) -> Result<(), Error> {
        if !self.view()?.states.contains_key(name) {
            return Ok(());
        }
        self.step(Step::State { name: name.into(), value: None })
    }

    pub(super) fn kept_change(&self, kind: &'static str, id: &str) -> Result<Option<Value>, Error> {
        self.latest(
            |step| match step {
                Step::Change { kind: made, id: of, value } if *made == kind && of == id => Some(value.clone()),
                _ => None,
            },
            |tables| tables.change(kind, id),
        )
    }

    /// Every change of a kind, by ID. (Not within a change of them.)
    pub(super) fn kept_changes(&self, kind: &'static str) -> Result<Vec<(String, Value)>, Error> {
        self.check_ready()?;
        Ok(self.saved.database.read(|tables| tables.changes(kind))?)
    }

    pub(super) fn put_change(&self, kind: &'static str, id: &str, value: &impl Serialize) -> Result<(), Error> {
        let value = serde_json::to_value(value).map_err(io::Error::other)?;
        self.step(Step::Change { kind, id: id.into(), value: Some(value) })
    }

    pub(super) fn remove_change(&self, kind: &'static str, id: &str) -> Result<(), Error> {
        self.step(Step::Change { kind, id: id.into(), value: None })
    }

    /// How many items are known to be deleted for good.
    pub(super) fn deletions(&self) -> Result<u64, Error> {
        Ok(self.saved.database.read(|tables| tables.deletions())?)
    }

    pub(super) fn deleted(&self, setup: &str) -> Result<Vec<(String, i64)>, Error> {
        let all = self.saved.database.read(|tables| tables.deleted())?;
        let mut deleted: Vec<_> = all.into_iter().filter(|(_, v)| v["setup"].as_str().is_none_or(|id| id == setup))
            .map(|(id, v)| (id, v["at"].as_f64().unwrap_or_default() as i64)).collect();
        deleted.sort_unstable_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        Ok(deleted)
    }

    pub(super) fn fence(&self, kind: Fence, id: &str) -> Result<Option<Value>, Error> {
        self.latest(
            |step| match step {
                Step::Fence { kind: made, id: of, value } if *made == kind && of == id => Some(Some(value.clone())),
                _ => None,
            },
            |tables| tables.fence(kind, id),
        )
    }

    pub(super) fn put_fence(&self, kind: Fence, id: &str, value: Value) -> Result<(), Error> {
        self.step(Step::Fence { kind, id: id.into(), value })
    }

    pub(super) fn receipt(&self, kind: &'static str, id: &str) -> Result<Option<Receipt>, Error> {
        self.latest(
            |step| match step {
                Step::Receipt { kind: made, id: of, receipt } if *made == kind && of == id => Some(receipt.clone()),
                _ => None,
            },
            |tables| tables.receipt(kind, id),
        )
    }

    pub(super) fn made(&self, id: &str) -> Result<Option<Made>, Error> {
        self.latest(
            |step| match step {
                Step::Made { id: of, made } if of == id => Some(Some(made.clone())),
                _ => None,
            },
            |tables| tables.made(id),
        )
    }

    /// The queue and the IDs of the changes made in it, by item, of one moment: another computer
    /// must have a change where it's told it was made, and the other way round. (Not within a change.)
    pub(super) fn view_and_made(&self) -> Result<(Arc<View>, HashMap<String, Vec<String>>), Error> {
        self.view()?;
        let _saving = self.saved.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let view = self.saved.view.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or(Error::Busy)?;
        let mut by_item = HashMap::<String, Vec<String>>::new();
        for (id, item) in self.saved.database.read(|tables| tables.all_made())? {
            if !id.starts_with('!') {
                by_item.entry(item).or_default().push(id);
            }
        }
        Ok((view, by_item))
    }

    /// Saved with the change it's of. One of this computer's own that waits for the main is made by
    /// this: it shows no more.
    pub(super) fn put_made(&self, id: &str, made: Made) -> Result<(), Error> {
        self.change(|| {
            for entry in self.view()?.waiting().iter().filter(|entry| entry.shown.made.is_none() && entry.made_id().as_deref() == Some(id)) {
                waiting::mark_made(self, &entry.id, &made.item)?;
            }
            self.step(Step::Made { id: id.into(), made })
        })
    }

    /// Keeps a change of the main's that this computer took in, for whichever is the main later.
    pub(super) fn put_step(&self, before: String, diff: Diff) -> Result<(), Error> {
        self.step(Step::Counted { before, diff })
    }

    /// Whether the changes kept here lead from one check to another.
    pub(super) fn steps_lead(&self, from: &str, to: &str) -> Result<bool, Error> {
        self.check_ready()?;
        Ok(self.saved.database.read(|tables| tables.steps_lead(from, to))?)
    }

    #[cfg(test)]
    pub(super) fn steps_since(&self, check: &str) -> Result<Option<Vec<Value>>, Error> {
        Ok(self.view_and_steps(check)?.1)
    }

    /// The queue and the main's changes since it was at `check`, oldest first, of one moment. (Not
    /// within a change.) None: that's not known here.
    pub(super) fn view_and_steps(&self, check: &str) -> Result<(Arc<View>, Option<Vec<Value>>), Error> {
        self.view()?;
        let _saving = self.saved.saving.lock().unwrap_or_else(PoisonError::into_inner);
        let view = self.saved.view.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or(Error::Busy)?;
        let steps = self.saved.database.read(|tables| tables.steps_since(check))?;
        let steps = steps.map(|kept| steps::told(kept, &[&view.own, &view.copy])).transpose()?.flatten();
        Ok((view, steps))
    }

    pub(super) fn forget_made_before(&self, at: i64) -> Result<(), Error> {
        self.step(Step::MadeBefore(at))
    }

    pub(super) fn put_receipt(&self, kind: &'static str, id: &str, receipt: Receipt) -> Result<(), Error> {
        self.step(Step::Receipt { kind, id: id.into(), receipt: Some(receipt) })
    }

    pub(super) fn remove_receipt(&self, kind: &'static str, id: &str) -> Result<(), Error> {
        self.step(Step::Receipt { kind, id: id.into(), receipt: None })
    }

    /// Lets go of requests that can't come again.
    pub(super) fn forget_acts_until(&self, now: i64) -> Result<(), Error> {
        self.step(Step::ActsUntil(now))
    }

    /// Lets go of what tool calls answered before `at`: each keeps its ID and digest.
    pub(super) fn forget_answers_before(&self, at: i64) -> Result<(), Error> {
        self.step(Step::AnswersBefore(at))
    }
}

/// The files that these rows say were taken off their items, of the items as they were: each with the
/// files that stay. (One that a row only lacks may still be wanted.)
fn removed_files(before: &Items, rows: &[Row]) -> Vec<(String, Vec<Value>, Vec<Value>)> {
    let with: HashMap<&str, &Row> = rows.iter()
        .filter(|row| reconcile::files_taken(&row.item))
        .filter_map(|row| Some((row.id()?, row)))
        .collect();
    if with.is_empty() {
        return Vec::new();
    }
    before.iter().filter_map(|item| {
        let row = with.get(item.id.as_str())?;
        let removed: Vec<_> = item.files.iter().filter(|file| reconcile::file_taken(&row.item, file)).cloned().collect();
        (!removed.is_empty()).then(|| (item.id.clone(), removed, super::store::array(row.item.get("files")).to_vec()))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(id: &str) -> Row {
        Row::new("usr_you", json!({"id": format!("wqi_{id:a<20}"), "title": id, "status": "todo"}))
    }

    fn titles(store: &Store) -> Vec<String> {
        store.view().unwrap().items(&Place::Own).iter().map(|item| item.title.clone()).collect()
    }

    #[test]
    fn a_list_left_in_files_is_told_of_until_there_is_a_database() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        assert!(!store.left_in_files());
        std::fs::create_dir_all(store.root.join("queues")).unwrap();
        assert!(store.left_in_files());
        store.open().unwrap();
        assert!(!store.left_in_files());
        assert!(titles(&store).is_empty());
    }

    /// A row that says a file was taken off its item takes it off this disk. One that only lacks a file doesn't.
    #[test]
    fn only_files_said_to_be_taken_off_go_with_a_copys_change() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        store.open().unwrap();
        let file = |name: &str| json!({"name":name,"size":4,"sha256":kuvo_wire::keys::encode(&<sha2::Sha256 as sha2::Digest>::digest(name)),"type":"text/plain","at":1});
        let files = [file("gone"), file("lost"), file("kept")];
        let mut item = row("one");
        item.item["files"] = json!(files);
        let id = item.id().unwrap().to_owned();
        for file in &files {
            super::super::attachments::keep(&store, &id, file, file["name"].as_str().unwrap().as_bytes()).unwrap();
        }
        let mark = || Mark { setup: "lab".into(), ..Default::default() };
        store.adopt_copy(mark(), vec![item.clone()], vec![], true).unwrap();
        item.item["files"] = json!([files[2]]);
        item.item["revisions"] = json!({format!("f:{}", reconcile::file_id(&files[0])): [2, "main"]});
        store.adopt_copy(mark(), vec![item], vec![], true).unwrap();
        let here: Vec<_> = files.iter().map(|file| super::super::attachments::called(&store, &id, file).is_some()).collect();
        assert_eq!(here, [false, true, true]);
    }

    fn removed_database(home: &Path) -> Store {
        // (No other store of the home is open here any more.)
        let root = home.join("run/work-queue");
        for name in ["queue.db", "queue.db-wal", "queue.db-shm"] {
            let _ = std::fs::remove_file(root.join(name));
        }
        let store = Store::new(home);
        store.open().unwrap();
        store
    }

    #[test]
    fn a_missing_database_is_never_an_empty_list() {
        let home = tempfile::tempdir().unwrap();
        {
            let store = Store::new(home.path());
            store.open().unwrap();
            store.available().unwrap();
            store.save_items(Place::Own, vec![row("one")], Vec::new()).unwrap();
        }
        {
            let store = Store::new(home.path());
            store.open().unwrap();
            store.available().unwrap();
            assert_eq!(titles(&store).len(), 1);
        }
        assert!(matches!(removed_database(home.path()).available(), Err(Error::Missing)));
        // Also after another start, with something of its own in the new one.
        {
            let store = Store::new(home.path());
            store.open().unwrap();
            store.put_state(state::OPENED, &json!({"at":1})).unwrap();
            assert!(matches!(store.available(), Err(Error::Missing)));
        }
        let store = Store::new(home.path());
        store.open().unwrap();
        assert!(matches!(store.available(), Err(Error::Missing)));
        // The main gives its list: it's that one from then on.
        let mark = Mark { setup: "lab".into(), main: "main".into(), term: 2, seq: 1, check: "given".into() };
        store.put_state(state::COPY, &mark).unwrap();
        store.available().unwrap();
        drop(store);
        let store = Store::new(home.path());
        store.open().unwrap();
        store.available().unwrap();
        drop(store);
        // One who wants to begin again takes the receipt away too.
        std::fs::remove_file(home.path().join("run/work-queue").join(RECEIPT)).unwrap();
        removed_database(home.path()).available().unwrap();
    }

    #[test]
    fn confirmed_empty_is_durable_and_does_not_replace_a_list() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        store.open().unwrap();
        assert!(!store.saved.start_empty(true).unwrap());
        drop(store);
        let store = removed_database(home.path());
        assert!(matches!(store.available(), Err(Error::Missing)));
        assert!(store.saved.start_empty(false).unwrap());
        assert!(matches!(store.available(), Err(Error::Missing)));
        assert!(store.saved.start_empty(true).unwrap());
        store.available().unwrap();
        drop(store);
        let store = Store::new(home.path());
        store.open().unwrap();
        store.available().unwrap();
        store.save_items(Place::Own, vec![row("one")], Vec::new()).unwrap();
        assert!(!store.saved.start_empty(true).unwrap());
        assert_eq!(titles(&store).len(), 1);
    }

    #[test]
    fn an_empty_list_and_one_an_earlier_version_kept_are_never_called_missing() {
        let home = tempfile::tempdir().unwrap();
        for _ in 0..3 {
            let store = Store::new(home.path());
            store.open().unwrap();
            store.available().unwrap();
        }
        // Beta 104 saves no receipt, and its list has nothing about one.
        let home = tempfile::tempdir().unwrap();
        for receipt in [false, true] {
            let store = Store::new(home.path());
            let one = row("one");
            store.saved.database.write(|tables| {
                tables.remove_state(state::KEPT)?;
                tables.put_item(OWN, &one.owner, one.item.as_object().unwrap())
            }).unwrap();
            assert_eq!(store.root.join(RECEIPT).exists(), receipt);
            store.open().unwrap();
            store.available().unwrap();
            assert_eq!(titles(&store).len(), 1);
        }
    }

    /// What an earlier version kept in an item is never in one here, whoever it comes from and also
    /// where it was saved with it: a change of it is as small as any, and others get there by it.
    #[test]
    fn no_item_is_kept_with_what_an_earlier_version_kept_in_it() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let old = |id: &str| {
            let mut row = row(id);
            row.item["status"] = "in-progress".into();
            row.item["sessions"] = json!([{"session":"ses_one","since":1,"activeTurn":{"running":true},"firstTurn":true}]);
            row.item["automaticProgress"] = json!({"from":"todo","to":"in-progress","session":"ses_one","at":5});
            row.item["needsYouAutomatically"] = json!(["ses_one"]);
            row.item["creationReceipt"] = json!({"operation":"op"});
            row.item["toolReplies"] = json!({(format!("op-{id}")):{"text":"Done."}});
            row.item["routeWrites"] = json!({"sender":[format!("wqa_{id}")]});
            row
        };
        let one = old("one");
        store.saved.database.write(|tables| tables.put_item(OWN, &one.owner, one.item.as_object().unwrap())).unwrap();
        let mark = MainMark { setup: "lab".into(), term: 3, seq: 7, ready: true, check: String::new() };
        store.saved.database.write(|tables| tables.put_state(state::MAIN, &serde_json::to_value(&mark).unwrap())).unwrap();
        store.open().unwrap();
        store.save_items(Place::Own, vec![old("two")], Vec::new()).unwrap();
        store.save_items(Place::Copy, vec![old("copied")], Vec::new()).unwrap();
        drop(store);
        let store = Store::new(home.path());
        for place in [OWN, COPY] {
            for item in store.saved.database.read(|tables| tables.items(place)).unwrap() {
                let mut plain = row(item.json["title"].as_str().unwrap());
                plain.item["sessions"] = json!([{"session":"ses_one","since":1}]);
                assert_eq!(item.json, plain.item);
            }
        }
        for made in ["op-one", "wqa_one", "op-two", "wqa_two", "op-copied"] {
            assert!(store.made(&waiting::made_id(made)).unwrap().is_some(), "{made} would be made again");
        }
        let was = store.view().unwrap();
        let mut edited = was.items(&Place::Own)[0].row();
        edited["title"] = "Reaped".into();
        store.save_items(Place::Own, vec![Row::new("usr_you", edited)], Vec::new()).unwrap();
        let before = was.state::<MainMark>(state::MAIN).unwrap().unwrap();
        let steps = store.steps_since(&before.check).unwrap().unwrap();
        assert_eq!(steps.len(), 1);
        let patch = &steps[0]["items"][0][1];
        assert_eq!(patch["title"], "Reaped");
        assert_eq!(patch.as_object().unwrap().len(), 2);
        assert!(patch["revisions"][1]["title"].is_array());
        let diff = serde_json::from_value(steps[0].clone()).unwrap();
        assert!(steps::Applying::new(&was.items(&Place::Own), before.position(), before.check).take(&diff));
    }

    #[test]
    fn a_part_that_fails_is_taken_back_and_the_rest_is_saved() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let ran = std::rc::Rc::new(RefCell::new(Vec::new()));
        let once = |name: &'static str| { let ran = ran.clone(); store.once_saved(move || ran.borrow_mut().push(name)); };
        store.change(|| {
            store.save_items(Place::Own, vec![row("kept")], Vec::new())?;
            once("kept");
            let part = store.change(|| {
                store.save_items(Place::Own, vec![row("lost")], Vec::new())?;
                once("lost");
                assert_eq!(titles(&store), ["kept", "lost"]);
                Err::<(), Error>(Error::Busy)
            });
            assert!(part.is_err());
            assert_eq!(titles(&store), ["kept"]);
            assert!(ran.borrow().is_empty());
            Ok::<_, Error>(())
        }).unwrap();
        assert_eq!(*ran.borrow(), ["kept"]);
        assert_eq!(titles(&store), ["kept"]);
        let saved = store.saved.database.read(|tables| tables.items(OWN)).unwrap();
        assert_eq!(saved.len(), 1);

        let whole = store.change(|| {
            store.save_items(Place::Own, vec![row("never")], Vec::new())?;
            Err::<(), Error>(Error::Busy)
        });
        assert!(whole.is_err());
        assert_eq!(titles(&store), ["kept"]);
    }

    /// Kuvo runs for weeks: what a change replaced isn't held on to.
    #[test]
    fn a_replaced_list_is_let_go() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        store.save_items(Place::Own, vec![row("one")], Vec::new()).unwrap();
        let before = Arc::downgrade(&store.view().unwrap().items(&Place::Own));
        assert!(before.upgrade().is_some());
        store.change(|| {
            store.save_items(Place::Own, vec![row("two")], Vec::new())?;
            store.save_items(Place::Own, vec![row("three")], Vec::new())
        }).unwrap();
        assert!(before.upgrade().is_none());
    }
}
