use super::{copies::reconcile::Links, saved::{Place, Saved}, status};
use kuvo_store::{
    format::{self, Fields},
    locks::{LINE_LIMIT, Turn},
    sqlite,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use thiserror::Error;

pub(super) const COLORS: [&str; 10] = [
    "coral", "orange", "amber", "lime", "mint", "sky", "indigo", "violet", "pink", "graphite",
];

#[derive(Debug, Error)]
pub(super) enum Error {
    #[error(transparent)]
    Format(#[from] format::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("The Work Queue can't be read or saved: {0}")]
    Database(sqlite::Error),
    #[error("The Work Queue is still starting.")]
    Starting,
    #[error("The saved Work Queue database is missing. Turn on your other computers to get the list back, or put run/work-queue/queue.db back from a backup and restart Kuvo.")]
    Missing,
    #[error("The Work Queue is busy. Try again in a moment.")]
    Busy,
}

impl From<sqlite::Error> for Error {
    fn from(error: sqlite::Error) -> Self {
        match error {
            sqlite::Error::Format(error) => Self::Format(error),
            sqlite::Error::ReadLease(error) => Self::Io(error),
            error if error.busy() => Self::Busy,
            error => Self::Database(error),
        }
    }
}

/// The turn of one that changes the queue: from the items it's planned from to the change saved.
/// One held a second or more is logged with what held it and for how long.
///
/// It stays on the thread that took it (it isn't `Send`): the thread comes first, then the turn,
/// and it's let go once that thread's work is done. Held while waiting for another thread, for the
/// setup or for a lock, it kept every writer waiting as long.
#[must_use]
pub(crate) struct QueueLock {
    _here: std::marker::PhantomData<*const ()>,
    turn: Option<Turn>,
    since: std::time::Instant,
    by: &'static std::panic::Location<'static>,
}

impl QueueLock {
    #[cfg(test)]
    #[track_caller]
    pub(super) fn take(root: &Path) -> io::Result<Self> {
        Self::take_by(root, true, std::panic::Location::caller())
    }

    /// Waits behind the ones that asked before it. Without `waits`: only if no one has it.
    pub(super) fn take_by(root: &Path, waits: bool, by: &'static std::panic::Location<'static>) -> io::Result<Self> {
        let turn = Turn::take(&root.join(".turn"), if waits { LINE_LIMIT } else { Duration::ZERO })?;
        Ok(Self { _here: std::marker::PhantomData, turn: Some(turn), since: std::time::Instant::now(), by })
    }
}

impl Drop for QueueLock {
    fn drop(&mut self) {
        let held = self.since.elapsed();
        drop(self.turn.take());
        if held >= *LONG_HOLD {
            eprintln!(
                "{} Work Queue: held for {:.3} s by {}:{}.",
                // Round the full timestamp (not truncated milliseconds) for the diagnostic log.
                jiff::Timestamp::now().round(jiff::Unit::Millisecond).unwrap_or_else(|_| jiff::Timestamp::now()),
                held.as_secs_f64(),
                self.by.file(),
                self.by.line(),
            );
        }
    }
}

/// How long a hold is before it's logged: a second (every hold, with `KUVO_TEST_QUEUE_HOLDS` set,
/// for a test that measures them).
static LONG_HOLD: std::sync::LazyLock<Duration> = std::sync::LazyLock::new(|| {
    if std::env::var_os("KUVO_TEST_QUEUE_HOLDS").is_some() {
        Duration::ZERO
    } else {
        Duration::from_secs(1)
    }
});

/// How long a request waits for the queue to open, just after the box started.
const OPENS_WITHIN: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub(super) struct Store {
    pub root: PathBuf,
    pub(super) saved: Arc<Saved>,
    pub(super) computer: String,
    /// What the sessions on the items do, once that's followed here (`turns`).
    turns: Option<Arc<super::turns::Turns>>,
    startup: tokio::sync::watch::Sender<Startup>,
}

/// Ordinary readers may use a standalone Store immediately; the resident opens its store
/// after the server can answer. No reader waits on a cold parse while holding an async worker.
#[derive(Clone, Default)]
enum Startup {
    /// The box isn't answering yet.
    Pending,
    /// The box answers, and the queue is being read for the first time.
    Opening,
    #[default]
    Ready,
    Unsupported { family: String, found: String, current: u32 },
}

impl Store {
    pub fn new(home: &Path) -> Self {
        let root = home.join("run").join("work-queue");
        Self { saved: Saved::of(&root), computer: String::new(), root, turns: None, startup: tokio::sync::watch::channel(Startup::Ready).0 }
    }

    pub(super) fn deferred(home: &Path) -> Self {
        let mut store = Self::new(home);
        store.startup = tokio::sync::watch::channel(Startup::Pending).0;
        store
    }

    pub(super) fn with_turns(self, turns: super::turns::Turns) -> Self {
        Self { turns: Some(Arc::new(turns)), ..self }
    }

    pub(super) fn check_ready(&self) -> Result<(), Error> {
        match &*self.startup.borrow() {
            Startup::Pending | Startup::Opening => Err(Error::Starting),
            Startup::Unsupported { family, found, current } => Err(format::Error::Unsupported {
                family: family.clone(), found: found.clone(), current: *current,
            }.into()),
            Startup::Ready => Ok(()),
        }
    }

    /// `check_ready`, for what's shown or changed: the list of a missing database isn't an empty one.
    pub(super) fn available(&self) -> Result<(), Error> {
        self.check_ready()?;
        if self.saved.missing() { Err(Error::Missing) } else { Ok(()) }
    }

    pub(super) async fn wait_ready(&self) -> Result<(), Error> {
        let mut startup = self.startup.subscribe();
        let _ = startup.wait_for(|state| !matches!(state, Startup::Pending | Startup::Opening)).await;
        self.check_ready()
    }

    /// `wait_ready`, for a request someone waits on: a queue that takes longer than that to open
    /// is said to be still starting, and one that can't be read is said so at once.
    pub(super) async fn opened(&self) -> Result<(), Error> {
        match tokio::time::timeout(OPENS_WITHIN, self.wait_ready()).await {
            Ok(ready) => ready?,
            Err(_) => self.check_ready()?,
        }
        self.available()
    }

    /// Waits until the box answers requests, whether or not the queue can be read by then.
    pub(super) async fn wait_serving(&self) {
        let _ = self.startup.subscribe().wait_for(|state| !matches!(state, Startup::Pending)).await;
    }

    /// Reads the queue before its handlers are admitted. One saved by a later version holds this
    /// service closed, not the other services on this computer.
    pub(super) async fn load(&self, stopping: tokio_util::sync::CancellationToken) {
        self.startup.send_replace(Startup::Opening);
        // (Kuvo that's just being replaced can still be saving its last change.)
        let loaded = loop {
            let store = self.clone();
            let loaded = tokio::task::spawn_blocking(move || store.open()).await;
            if stopping.is_cancelled() { return; }
            if !matches!(&loaded, Ok(Err(Error::Busy))) { break loaded; }
        };
        let state = match loaded {
            Ok(Err(Error::Format(format::Error::Unsupported { family, found, current }))) => {
                eprintln!("Work Queue unavailable on startup: {family} format version {found} is unsupported");
                Startup::Unsupported { family, found, current }
            }
            Ok(Err(error)) => {
                // Each read and write is refused while it can't be read, and tries it again.
                eprintln!("Work Queue unavailable on startup: {error}");
                Startup::Ready
            }
            Err(error) => {
                eprintln!("Work Queue startup task: {error}");
                Startup::Ready
            }
            Ok(Ok(())) => Startup::Ready,
        };
        self.startup.send_replace(state);
    }

    /// The items this computer keeps itself: on the main (or a computer alone), the whole queue.
    /// What its writers change; everything else reads `items`.
    pub(crate) fn shared_items(&self) -> Result<Items, Error> {
        self.check_ready()?;
        Ok(self.view()?.items(&Place::Own))
    }

    /// The read copy of the main computer's items (`copies`), each marked `on_main`: none on the
    /// main itself, or where there's no main that keeps the queue.
    pub(crate) fn copy_items(&self) -> Result<Items, Error> {
        self.check_ready()?;
        let view = self.view()?;
        let copy = view.items(&Place::Copy);
        let Some(mark) = view.state::<super::copies::files::Mark>(kuvo_store::work_queue::state::COPY)? else { return Ok(copy) };
        let pending = view.items(&Place::Merge(mark.setup));
        if pending.is_empty() { return Ok(copy) }
        let links = [&copy, &pending].map(|items| super::copies::files::links_of(items));
        let mut items = copy.as_ref().clone();
        let mut positions: HashMap<String, usize> = items.iter().enumerate().map(|(i, item)| (item.id.clone(), i)).collect();
        for item in pending.iter() {
            if let Some(index) = positions.get(&item.id).copied() {
                items[index] = combined((&items[index], &links[0]), (item, &links[1]));
            } else {
                positions.insert(item.id.clone(), items.len());
                items.push(item.clone());
            }
        }
        Ok(Arc::new(items))
    }

    /// Every item this computer shows: the main's queue on the main, its read copy of it elsewhere
    /// (with its own items, until they've moved there), and the changes waiting for the main shown
    /// on them, each with the status it shows while sessions work on it (`turns`). Lists,
    /// `queue_list`, `queue_show` and every lookup read this.
    pub fn items(&self) -> Result<Items, Error> {
        let all = self.kept_items()?;
        Ok(match self.turns.as_deref() {
            Some(turns) => super::turns::shown(turns, all),
            None => all,
        })
    }

    /// These items, each as it shows.
    pub fn all_shown(&self, items: &[Arc<Item>]) -> Items {
        let items = Arc::new(items.to_vec());
        match self.turns.as_deref() {
            Some(turns) => super::turns::shown(turns, items),
            None => items,
        }
    }

    /// Which items here show another status than they keep, and why: what a list compares.
    pub fn covered(&self) -> Result<Vec<(String, super::turns::Covered)>, Error> {
        let Some(turns) = self.turns.as_deref() else { return Ok(Vec::new()) };
        let all = self.kept_items()?;
        Ok(super::turns::covered(turns, &all).into_iter().map(|(at, covered)| (all[at].id.clone(), covered)).collect())
    }

    /// An item as it shows. `working`: the session whose call this is, at work on what it's on.
    pub fn as_shown<'a>(&self, item: &'a Item, working: Option<&str>) -> std::borrow::Cow<'a, Item> {
        let covered = self.turns.as_deref().and_then(|turns| turns.now(working).covers(item).filter(|_| turns.followed()));
        let Some(covered) = covered else { return std::borrow::Cow::Borrowed(item) };
        let mut item = item.clone();
        super::turns::show(&mut item, covered);
        std::borrow::Cow::Owned(item)
    }

    /// Whether sessions at work show their items In progress by themselves.
    pub fn follows_turns(&self) -> bool {
        self.turns.as_deref().is_some_and(super::turns::Turns::followed)
    }

    /// The status in `row` was just chosen (`turns::hold`).
    pub fn hold(&self, owner: &str, row: &mut Value, working: Option<&str>, at: i64) {
        let (Some(turns), Some(mut item)) = (self.turns.as_deref(), Item::read(owner, row)) else { return };
        super::turns::hold(&mut item, &super::turns::Chosen::Now(&turns.now(working), at));
        row["sessions"] = item.sessions.into();
    }

    /// `items`, each with the status it keeps.
    pub fn kept_items(&self) -> Result<Items, Error> {
        let own = self.shared_items()?;
        let copy = self.copy_items()?;
        let mut all = if copy.is_empty() {
            own
        } else if own.is_empty() {
            copy
        } else {
            let links = [&copy, &own].map(|items| super::copies::files::links_of(items));
            let mut positions: HashMap<&str, usize> = HashMap::new();
            let mut all: Vec<Arc<Item>> = Vec::with_capacity(own.len() + copy.len());
            for item in copy.iter().chain(own.iter()) {
                match positions.get(item.id.as_str()) {
                    Some(&index) => all[index] = combined((&all[index], &links[0]), (item, &links[1])),
                    None => {
                        positions.insert(&item.id, all.len());
                        all.push(item.clone());
                    }
                }
            }
            Arc::new(all)
        };
        super::copies::waiting::overlay(self, &mut all)?;
        Ok(all)
    }

}

fn combined((copy, links): (&Arc<Item>, &Links), (item, others): (&Arc<Item>, &Links)) -> Arc<Item> {
    let row = super::copies::files::row_of;
    let joined = super::copies::reconcile::join_in((&row(copy), links), (&row(item), others));
    let mut merged = Item::read(&joined.owner, &joined.item).expect("two valid items");
    merged.on_main = true;
    merged.seen_holds = copy.seen_holds.clone();
    Arc::new(merged)
}

/// Every item of a view, shared with its other readers: one that's to be changed is copied first.
pub(super) type Items = Arc<Vec<Arc<Item>>>;

/// When an item last changed: its last edit, or its deletion.
pub(super) fn changed_at(item: &Item) -> f64 {
    item.updated.at.max(item.removed.as_ref().map_or(0.0, |removed| removed.at))
}

#[derive(Clone, Serialize)]
pub(super) struct Stamp {
    pub at: f64,
    pub by: Value,
}

impl Stamp {
    fn read(value: Option<&Value>, fallback: &Self) -> Self {
        let Some(value) = value else {
            return fallback.clone();
        };
        let Some(at) = value.get("at").and_then(Value::as_f64) else {
            return fallback.clone();
        };
        Self {
            at,
            by: value
                .get("by")
                .and_then(who)
                .unwrap_or_else(|| fallback.by.clone()),
        }
    }
}

pub(super) fn who(value: &Value) -> Option<Value> {
    let fields = value.as_object()?;
    if fields.get("user").and_then(Value::as_bool) == Some(true) {
        return Some(json!({"user": true}));
    }
    if let (Some(session), Some(name)) = (value["session"].as_str(), value["name"].as_str()) {
        return Some(json!({"session": session, "name": name}));
    }
    let kept: Fields = fields
        .iter()
        .filter(|(key, value)| {
            key.encode_utf16().count() <= 40
                && match value {
                    Value::String(text) => text.encode_utf16().count() <= 200,
                    Value::Number(_) | Value::Bool(_) => true,
                    _ => false,
                }
        })
        .take(10)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!kept.is_empty()).then_some(Value::Object(kept))
}

#[derive(Clone)]
/// (Its large parts are shared by its copies, so a list of every item is copied cheaply: each is
/// copied whole only where it's changed, `Arc::make_mut`.)
pub(super) struct Item {
    pub id: String,
    pub number: Option<f64>,
    pub owner: String,
    pub title: String,
    pub body: Arc<str>,
    /// As it shows, in what's read for showing (`Store::items`): else the one it keeps.
    pub status: String,
    /// The status it keeps, where it shows another.
    pub own_status: Option<String>,
    /// Since when a session on it waits for the person, where that's why it shows Needs you.
    pub asked: Option<i64>,
    pub order: f64,
    pub priority: String,
    pub labels: Vec<String>,
    pub created: Stamp,
    pub updated: Stamp,
    pub removed: Option<Stamp>,
    pub notes: Arc<Vec<Value>>,
    pub events: Arc<Vec<Value>>,
    pub files: Vec<Value>,
    pub links: Vec<Value>,
    pub sessions: Vec<Value>,
    pub handed: Vec<Value>,
    pub saved: Arc<Fields>,
    /// A read copy of the main computer's item: changed through the main (`copies`).
    pub on_main: bool,
    /// Local arrival time of each hold. What was here on opening predates every new turn.
    pub seen_holds: Vec<(String, i64)>,
    /// A change made here waits for the main to take it (`copies::waiting`).
    pub waiting: bool,
    /// Its digest, made once for the saved fields it was read with (named
    /// by their address) and shared with each copy of it. (Only the store's own lists are
    /// hashed, and they're never changed: a copy changed to be written isn't.)
    pub(super) digest: Arc<std::sync::OnceLock<(usize, [u8; 32])>>,
}

impl Item {
    /// The minimum identity without which a saved item cannot be shown or changed.
    fn identity(value: &Value) -> Option<(&str, &str)> {
        let fields = value.as_object()?;
        let id = fields.get("id")?.as_str().filter(|id| item_id(id))?;
        let title = fields.get("title")?.as_str()?;
        Some((id, title))
    }

    pub(super) fn read(owner: &str, value: &Value) -> Option<Self> {
        let saved = value.as_object()?;
        let (id, title) = Self::identity(value)?;
        let (id, title) = (id.to_owned(), title.to_owned());
        let number = positive_integer(&value["number"]);
        let (status, labels) = match value["status"].as_str().filter(|status| !status.is_empty()) {
            Some(status) => {
                let mut seen = HashSet::new();
                let labels = array(saved.get("labels"))
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| label_id(id) && seen.insert(*id))
                    .take(20)
                    .map(str::to_owned)
                    .collect();
                (limit(status, 40), labels)
            }
            None => {
                let (status, label) = status::category(value["category"].as_str(), None);
                (
                    status.into(),
                    label.into_iter().map(str::to_owned).collect(),
                )
            }
        };
        let user = Stamp {
            at: 0.0,
            by: json!({"user": true}),
        };
        let created = Stamp::read(saved.get("created"), &user);
        let updated = Stamp::read(saved.get("updated"), &created);
        let removed = value["removed"]["at"]
            .as_f64()
            .map(|_| Stamp::read(saved.get("removed"), &user));
        let list = |key, valid: fn(&Value) -> bool| -> Vec<Value> {
            array(saved.get(key))
                .iter()
                .filter(|entry| valid(entry))
                .cloned()
                .collect()
        };
        let mut events = list("events", |entry| {
            entry["at"].is_number()
                && entry["kind"]
                    .as_str()
                    .is_some_and(|kind| !kind.is_empty() && kind.encode_utf16().count() <= 40)
                && who(&entry["by"]).is_some()
                && entry["by"].to_string().encode_utf16().count() <= 500
                && entry.to_string().encode_utf16().count() <= 2000
        });
        events.drain(..events.len().saturating_sub(50));
        Some(Self {
            id,
            number,
            owner: owner.into(),
            title,
            status,
            labels,
            created,
            updated,
            removed,
            events: Arc::new(events),
            body: value["body"].as_str().unwrap_or_default().into(),
            order: value["order"].as_f64().unwrap_or_default(),
            priority: value["priority"]
                .as_str()
                .filter(|id| status::PRIORITIES.iter().any(|priority| priority.id == *id))
                .unwrap_or("normal")
                .into(),
            notes: Arc::new(list("notes", |entry| {
                entry["at"].is_number() && entry["text"].is_string() && who(&entry["by"]).is_some()
            })),
            files: list("files", |entry| {
                entry["name"].as_str().is_some_and(file_name) && entry["size"].is_number()
            })
            .into_iter()
            .map(|mut entry| {
                // COMPAT(2027-03-11): (A file kept without its type, as an older version kept it: typed by its name,
                // as a file attached now is.)
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                if !entry["type"].is_string() {
                    entry["type"] = super::attachments::staging::media_type(entry["name"].as_str().unwrap_or_default()).into();
                }
                entry
            })
            .collect(),
            links: list("links", |entry| entry["url"].is_string()),
            sessions: list("sessions", |entry| {
                entry["session"].as_str().is_some_and(session_id)
            }),
            handed: list("handed", |entry| {
                entry["from"].is_string() && entry["to"].is_string()
            }),
            own_status: None,
            asked: None,
            saved: Arc::new(saved.clone()),
            on_main: false,
            seen_holds: Vec::new(),
            waiting: false,
            digest: Arc::default(),
        })
    }

    /// A changed queue writes the same checked fields it reads, keeping newer fields.
    pub(super) fn normalized(mut self) -> Value {
        let mut saved = Arc::unwrap_or_clone(std::mem::take(&mut self.saved));
        for (key, value) in [
            ("id", self.id.into()),
            ("owner", self.owner.into()),
            ("title", self.title.into()),
            ("body", Value::from(&*self.body)),
            ("status", self.own_status.unwrap_or(self.status).into()),
            ("order", self.order.into()),
            ("labels", self.labels.into()),
            ("notes", Arc::unwrap_or_clone(self.notes).into()),
            ("files", self.files.into()),
            ("links", self.links.into()),
            ("sessions", self.sessions.into()),
            ("created", json!(self.created)),
            ("updated", json!(self.updated)),
        ] {
            saved.insert(key.into(), value);
        }
        let number = self.number.map(Value::from);
        let priority = (self.priority != "normal").then(|| self.priority.into());
        let removed = self.removed.map(|removed| json!(removed));
        for (key, value) in [
            ("number", number),
            ("priority", priority),
            ("removed", removed),
            ("category", None),
        ] {
            if let Some(value) = value {
                saved.insert(key.into(), value);
            } else {
                saved.remove(key);
            }
        }
        for (key, checked) in [("events", Arc::unwrap_or_clone(self.events)), ("handed", self.handed)] {
            if saved.get(key).is_some_and(Value::is_array) {
                saved.insert(key.into(), checked.into());
            } else {
                saved.remove(key);
            }
        }
        for name in ["wanted", "importedAs"] {
            if self
                .saved
                .get(name)
                .is_some_and(|value| positive_integer(value).is_none())
            {
                saved.remove(name);
            }
        }
        for name in ["backGranted", "stays"] {
            if saved.get(name).is_some_and(|value| *value != true) {
                saved.remove(name);
            }
        }
        if saved
            .get("doneAt")
            .is_some_and(|value| !value.is_number())
        {
            saved.remove("doneAt");
        }
        if saved
            .get("handedBy")
            .is_some_and(|value| !value.as_str().is_some_and(owner_id))
        {
            saved.remove("handedBy");
        }
        if let Some(fields) = saved
            .get_mut("progress")
            .and_then(Value::as_object_mut)
        {
            fields.retain(|key, value| {
                (key == "note" && value.is_string()) || (key == "value" && value.is_number())
            });
        } else {
            saved.remove("progress");
        }
        if saved
            .get("source")
            .is_some_and(|source| !source["kind"].is_string() || !source["ref"].is_string())
        {
            saved.remove("source");
        }
        Value::Object(saved)
    }

    /// What its fields and whose it is come to, whatever order they're kept in: made once for the
    /// fields it was read with, again for a copy whose fields were changed since.
    pub(super) fn digest(&self) -> [u8; 32] {
        let fields = Arc::as_ptr(&self.saved) as usize;
        if let Some((made, digest)) = self.digest.get()
            && *made == fields
        {
            return *digest;
        }
        let digest = kuvo_wire::json::digest(&super::copies::steps::document(&self.owner, &self.saved));
        let _ = self.digest.set((fields, digest));
        digest
    }

    /// Since when it's Needs you, or later: its last change, or the question that shows it so.
    pub fn needs_you_at(&self) -> i64 {
        self.asked.unwrap_or_default().max(self.updated.at as i64)
    }

    pub fn hold_seen(&self, session: &str) -> i64 {
        self.seen_holds.iter().find(|(id, _)| id == session).map_or(0, |(_, at)| *at)
    }

    pub fn source(&self) -> Option<&Value> {
        self.saved
            .get("source")
            .filter(|source| source["kind"].is_string() && source["ref"].is_string())
    }

    pub(crate) fn handed_by(&self) -> Option<&str> {
        self.saved
            .get("handedBy")
            .and_then(Value::as_str)
            .filter(|id| owner_id(id))
    }
}

pub(super) fn positive_integer(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|number| *number > 0.0 && number.fract() == 0.0)
}

pub(super) fn array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

pub(super) fn owner_id(id: &str) -> bool {
    id == "usr_you"
        || session_id(id)
        || id.strip_prefix("grp_").is_some_and(|tail| {
            bounded_ascii(tail, 1, 60, |byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit()
            })
        })
}

pub(super) fn session_id(id: &str) -> bool {
    id.strip_prefix("ses_")
        .is_some_and(|tail| bounded_ascii(tail, 1, 60, |byte| byte.is_ascii_alphanumeric()))
}

pub(super) fn item_id(id: &str) -> bool {
    id.strip_prefix("wqi_").is_some_and(|tail| {
        bounded_ascii(tail, 20, 20, |byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
        })
    })
}

pub(super) fn label_id(id: &str) -> bool {
    id.strip_prefix("lbl_")
        .or_else(|| id.strip_prefix("cat_"))
        .is_some_and(|tail| {
            bounded_ascii(tail, 1, 40, |byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
            })
        })
}

fn bounded_ascii(text: &str, min: usize, max: usize, test: impl Fn(u8) -> bool) -> bool {
    (min..=max).contains(&text.len()) && text.bytes().all(test)
}

pub(super) fn file_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.encode_utf16().count() <= 200
        && !name.contains(['/', '\\', '\0'])
}

pub(super) fn plain_name(text: &str) -> String {
    text.split(|ch: char| ch.is_whitespace() || matches!(ch, '\0'..='\u{001f}' | '\u{007f}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

pub(super) fn limit(text: &str, units: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|ch| {
            used += ch.len_utf16();
            used <= units
        })
        .collect()
}

/// Counts the changes saved in this program, as each is.
static WRITTEN: std::sync::LazyLock<tokio::sync::watch::Sender<u64>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(0).0);

/// A change was saved: told once each, to what follows the queue, the copy of the main's and what
/// waits for it included (#5340).
pub(super) fn notify_readers() {
    WRITTEN.send_modify(|count| *count = count.wrapping_add(1));
}

/// Told after each change saved in this program.
pub(super) fn writes() -> tokio::sync::watch::Receiver<u64> {
    WRITTEN.subscribe()
}

#[cfg(test)]
mod opening {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_request_waits_for_the_queue_to_open_and_no_longer_than_that() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::deferred(home.path());
        let began = tokio::time::Instant::now();
        assert!(matches!(store.opened().await, Err(Error::Starting)));
        assert_eq!(began.elapsed(), OPENS_WITHIN);

        let waiting = tokio::spawn({ let store = store.clone(); async move { store.opened().await } });
        tokio::time::sleep(Duration::from_secs(3)).await;
        store.startup.send_replace(Startup::Opening);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!waiting.is_finished());
        store.startup.send_replace(Startup::Ready);
        waiting.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_queue_that_cant_be_read_is_said_at_once() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::deferred(home.path());
        let waiting = tokio::spawn({ let store = store.clone(); async move { store.opened().await } });
        tokio::time::sleep(Duration::from_secs(1)).await;
        let began = tokio::time::Instant::now();
        store.startup.send_replace(Startup::Unsupported { family: "Work Queue".into(), found: "9".into(), current: 1 });
        assert!(matches!(waiting.await.unwrap(), Err(Error::Format(format::Error::Unsupported { .. }))));
        assert_eq!(began.elapsed(), Duration::ZERO);
    }
}

#[cfg(test)]
mod costs {
    use super::*;

    /// What the in-memory steps of a change cost at a queue's sizes: run by hand.
    #[test]
    #[ignore = "a measurement: run by hand"]
    fn measure_in_memory_steps() {
        for count in [150usize, 1_500, 6_000] {
            let word = "measured ";
            let rows: Vec<Value> = (0..count).map(|i| {
                let user = json!({"user":true});
                let agent = json!({"session":"ses_generated","name":"Generated work"});
                json!({
                    "id":format!("wqi_{i:020}"), "number":i + 1, "owner":"usr_you", "title":format!("Generated item {i}"),
                    "body":word.repeat(170), "status":"todo", "order":i, "labels":[],
                    "notes":(0..3).map(|n| json!({"at":n,"by":if n % 2 == 0 { &user } else { &agent },"text":word.repeat(35)})).collect::<Vec<_>>(),
                    "events":(0..10).map(|n| json!({"at":n,"by":&agent,"kind":"moved","from":"todo","to":"in-progress"})).collect::<Vec<_>>(),
                    "links":[{"url":format!("https://example.com/work/{i}")}],
                    "sessions":[{"session":"ses_generated","since":1}],
                    "created":{"at":1,"by":&user}, "updated":{"at":1,"by":&user},
                })
            }).collect();
            let bytes: Vec<Vec<u8>> = rows.iter().map(|row| serde_json::to_vec(row).unwrap()).collect();
            let time = |what: &str, work: &mut dyn FnMut()| {
                let started = std::time::Instant::now();
                for _ in 0..5 { work(); }
                eprintln!("{count:>5} items: {what:<28} {:>8.2} ms", started.elapsed().as_secs_f64() * 1e3 / 5.0);
            };
            time("parse every row", &mut || { std::hint::black_box(bytes.iter().map(|b| serde_json::from_slice::<Value>(b).unwrap()).count()); });
            let items: Vec<Item> = rows.iter().filter_map(|row| Item::read("usr_you", row)).collect();
            time("Item::read of every row", &mut || { std::hint::black_box(rows.iter().filter_map(|row| Item::read("usr_you", row)).count()); });
            time("clone every row", &mut || { std::hint::black_box(rows.clone()); });
            time("clone every Item", &mut || { std::hint::black_box(items.clone()); });
            time("compare every row", &mut || { std::hint::black_box(rows == rows.clone()); });
            time("hash every item", &mut || { std::hint::black_box(items.iter().map(|item| kuvo_wire::json::digest(&super::super::copies::steps::document(&item.owner, &item.saved))).count()); });
        }
    }
}
