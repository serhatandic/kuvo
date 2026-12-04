use super::{migration, status};
use kuvo_store::{
    files,
    format::{self, Fields, ObjectFormat},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use thiserror::Error;

pub(super) const QUEUE: ObjectFormat = ObjectFormat::additive("Work Queue owner file");
pub(super) const LABELS: ObjectFormat = ObjectFormat::additive("Work Queue labels");
pub(super) const COLORS: [&str; 10] = [
    "coral", "orange", "amber", "lime", "mint", "sky", "indigo", "violet", "pink", "graphite",
];

#[derive(Debug, Error)]
pub(super) enum Error {
    #[error(transparent)]
    Format(#[from] format::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{0}")]
    Migration(String),
    #[error("The Work Queue is still updating its copy. Try again in a moment.")]
    Transition,
    #[error("The Work Queue is busy. Try again in a moment.")]
    Busy,
}

pub(super) fn exclusive(
    path: &Path,
    wait: std::time::Duration,
) -> io::Result<kuvo_store::locks::OwnedLock> {
    kuvo_store::locks::OwnedLock::acquire(path, wait).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            return io::Error::new(
                io::ErrorKind::WouldBlock,
                "Kuvo Code is updating its link. Try again in a moment.",
            );
        }
        error
    })
}

#[derive(Clone)]
pub(super) struct Store {
    pub root: PathBuf,
    /// The items as last read, with the stamps of the files they were read from: read again only
    /// after one of them changed. A busy coordinator's queue of a thousand items
    /// was parsed again five times for each change in the conversation list (#5165). (A
    /// stopgap: the items are to have one owner in memory, and rounds to run for their own
    /// inputs, #5264.)
    parsed: Arc<Mutex<Option<Parsed>>>,
    /// The read copy of the main computer's items, read as `parsed` is (`copies`).
    copied: Arc<Mutex<Option<Parsed>>>,
    /// A read crossing an authority rename must not mix the two snapshots.
    transition_epoch: Arc<std::sync::atomic::AtomicU64>,
}

pub(super) struct TransitionGuard<'a>(&'a std::sync::atomic::AtomicU64);
impl Drop for TransitionGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// All the items as `items` gives them, with the Work Queue writes made here and the stamps of the
/// files when they were read. (The count catches a file written again within one tick of the
/// file system's clock into an inode just freed, with its old size: a stamp alone can't.)
type Parsed = ((u64, Vec<(PathBuf, files::FileStamp)>), Arc<Vec<Item>>);

/// The Work Queue writes this program made.
static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Store {
    pub fn new(home: &Path) -> Self {
        Self::at(home.join("run").join("work-queue"))
    }

    pub fn at(root: PathBuf) -> Self {
        Self { root, parsed: Arc::default(), copied: Arc::default(), transition_epoch: Arc::default() }
    }

    /// The items this computer keeps itself, as saved: on the main (or a computer alone), the whole
    /// queue. What its writers change; everything else reads `items`.
    pub fn kept(&self) -> Result<Vec<Item>, Error> {
        self.shared_items().map(|items| items.as_ref().clone())
    }

    /// `kept`, shared: for reading only, without a copy of each. Read again only after a queue
    /// file changed.
    pub(crate) fn shared_items(&self) -> Result<Arc<Vec<Item>>, Error> {
        self.stable_read(|| self.read_shared_items())
    }

    fn read_shared_items(&self) -> Result<Arc<Vec<Item>>, Error> {
        match migration::migrate(&self.root) {
            Err(error @ Error::Format(format::Error::Unsupported { .. })) => return Err(error),
            Err(error) => eprintln!(
                "Work Queue: its items couldn't be moved over to statuses yet ({error}): shown as they are, and tried again."
            ),
            Ok(()) => {}
        }
        // (A computer whose own items went to the main keeps their files where they were, set
        // aside: read no more here, and found as they were by an older version.)
        if super::items::moved_path(self).exists() {
            return Ok(Arc::new(Vec::new()));
        }
        Self::parse_folder(&self.root.join("queues"), &self.parsed, false)
    }

    /// The read copy of the main computer's items (`copies`), each marked `on_main`: none on the
    /// main itself, or where there's no main that keeps the queue.
    pub(crate) fn copy_items(&self) -> Result<Arc<Vec<Item>>, Error> {
        self.stable_read(|| self.read_copy_items())
    }

    fn read_copy_items(&self) -> Result<Arc<Vec<Item>>, Error> {
        let copy = Self::parse_folder(&super::copies::files::copy_queues(self), &self.copied, true)?;
        match std::fs::symlink_metadata(self.root.join("copy-merges")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(copy),
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        let Some(mark) = super::copies::files::checked_mark(self)? else { return Ok(copy) };
        let pending = super::copies::files::pending_merges(self, &mark.setup)?;
        if pending.is_empty() { return Ok(copy) }
        let mut items = copy.as_ref().clone();
        let mut positions: HashMap<String, usize> = items.iter().enumerate().map(|(i, item)| (item.id.clone(), i)).collect();
        for row in pending {
            let Some(mut item) = Item::read(&row.owner, &row.item) else { continue };
            item.on_main = true;
            if let Some(index) = positions.get(&item.id).copied() {
                if changed_at(&item) > changed_at(&items[index]) {
                    items[index] = item;
                }
            } else {
                positions.insert(item.id.clone(), items.len());
                items.push(item);
            }
        }
        Ok(Arc::new(items))
    }

    /// Every item this computer shows: the main's queue on the main, its read copy of it elsewhere
    /// (with its own items, until they've moved there), and the changes waiting for the main shown
    /// on them. Lists, `queue_list`, `queue_show` and every lookup read this.
    pub fn items(&self) -> Result<Vec<Item>, Error> {
        self.stable_read(|| self.read_items())
    }

    fn read_items(&self) -> Result<Vec<Item>, Error> {
        let own = self.read_shared_items()?;
        let copy = self.read_copy_items()?;
        let mut all = if copy.is_empty() {
            own.as_ref().clone()
        } else {
            let mut positions: HashMap<&str, usize> = HashMap::new();
            let mut all: Vec<Item> = Vec::with_capacity(own.len() + copy.len());
            for item in copy.iter().chain(own.iter()) {
                match positions.get(item.id.as_str()) {
                    Some(&index) if changed_at(&all[index]) >= changed_at(item) => {}
                    Some(&index) => all[index] = item.clone(),
                    None => {
                        positions.insert(&item.id, all.len());
                        all.push(item.clone());
                    }
                }
            }
            all
        };
        super::copies::waiting::overlay(self, &mut all)?;
        Ok(all)
    }

    pub(super) fn transition_guard(&self) -> TransitionGuard<'_> {
        self.transition_epoch.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        TransitionGuard(&self.transition_epoch)
    }

    // The durable journal fences interrupted writes; this per-store epoch
    // catches a live transition that starts and finishes during a read.
    fn stable_read<T>(&self, mut read: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {
        use std::time::{Duration, Instant};
        let until = Instant::now() + Duration::from_millis(250);
        loop {
            let before = self.transition_epoch.load(std::sync::atomic::Ordering::Acquire);
            if before % 2 == 0 && !super::copies::files::transition_pending(self)? {
                let value = read();
                if !super::copies::files::transition_pending(self)?
                    && before == self.transition_epoch.load(std::sync::atomic::Ordering::Acquire) {
                    return value;
                }
            }
            if Instant::now() >= until {
                return Err(Error::Transition);
            }
            // Live small copy commits should not make a normal read refuse.
            // A journal which cannot settle is still a refusal, never empty.
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn parse_folder(
        queues: &Path,
        cache: &Mutex<Option<Parsed>>,
        on_main: bool,
    ) -> Result<Arc<Vec<Item>>, Error> {
        let mut items: Vec<Option<Item>> = Vec::new();
        let mut positions: HashMap<String, usize> = HashMap::new();
        let files = queue_files_checked(queues)?;
        // (Stamped before they're read: a change while reading shows as a new stamp next time.)
        let writes = WRITES.load(std::sync::atomic::Ordering::Acquire);
        let stamps = files.iter()
            .map(|file| Some((file.clone(), files::file_stamp(file).ok().flatten()?)))
            .collect::<Option<Vec<_>>>()
            .map(|stamps| (writes, stamps));
        if let (Some(stamps), Some((kept, all))) = (&stamps, &*cache.lock().expect("Work Queue items"))
            && stamps == kept
        {
            return Ok(all.clone());
        }
        for file in files {
            let Some(owner) = file
                .file_stem()
                .and_then(|name| name.to_str())
                .filter(|name| owner_id(name))
            else {
                continue;
            };
            let Some(fields) = read_owner_fields(&file, owner)? else {
                continue;
            };
            let mut seen = HashSet::new();
            for mut item in array(fields.get("items"))
                .iter()
                .filter_map(|value| Item::read(owner, value))
            {
                if !seen.insert(item.id.clone()) {
                    continue;
                }
                item.on_main = on_main;
                if let Some(&index) = positions.get(&item.id) {
                    if items[index]
                        .as_ref()
                        .is_some_and(|other| other.updated.at > item.updated.at)
                    {
                        continue;
                    }
                    items[index] = None;
                }
                positions.insert(item.id.clone(), items.len());
                items.push(Some(item));
            }
        }
        let all = Arc::new(items.into_iter().flatten().collect::<Vec<_>>());
        *cache.lock().expect("Work Queue items") = stamps.map(|stamps| (stamps, all.clone()));
        Ok(all)
    }
}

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
pub(super) struct Item {
    pub id: String,
    pub number: Option<f64>,
    pub owner: String,
    pub title: String,
    pub body: String,
    pub status: String,
    pub order: f64,
    pub priority: String,
    pub labels: Vec<String>,
    pub created: Stamp,
    pub updated: Stamp,
    pub removed: Option<Stamp>,
    pub notes: Vec<Value>,
    pub events: Vec<Value>,
    pub files: Vec<Value>,
    pub links: Vec<Value>,
    pub sessions: Vec<Value>,
    pub handed: Vec<Value>,
    pub saved: Fields,
    /// A read copy of the main computer's item: changed through the main (`copies`).
    pub on_main: bool,
    /// A change made here waits for the main to take it (`copies::waiting`).
    pub waiting: bool,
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
            events,
            body: value["body"].as_str().unwrap_or_default().into(),
            order: value["order"].as_f64().unwrap_or_default(),
            priority: value["priority"]
                .as_str()
                .filter(|id| status::PRIORITIES.iter().any(|priority| priority.id == *id))
                .unwrap_or("normal")
                .into(),
            notes: list("notes", |entry| {
                entry["at"].is_number() && entry["text"].is_string() && who(&entry["by"]).is_some()
            }),
            files: list("files", |entry| {
                entry["name"].as_str().is_some_and(file_name) && entry["size"].is_number()
            }),
            links: list("links", |entry| entry["url"].is_string()),
            sessions: list("sessions", |entry| {
                entry["session"].as_str().is_some_and(session_id)
            }),
            handed: list("handed", |entry| {
                entry["from"].is_string() && entry["to"].is_string()
            }),
            saved: saved.clone(),
            on_main: false,
            waiting: false,
        })
    }

    /// A changed queue writes the same checked fields it reads, keeping newer fields.
    pub(super) fn normalized(mut self) -> Value {
        for (key, value) in [
            ("id", self.id.into()),
            ("owner", self.owner.into()),
            ("title", self.title.into()),
            ("body", self.body.into()),
            ("status", self.status.into()),
            ("order", self.order.into()),
            ("labels", self.labels.into()),
            ("notes", self.notes.into()),
            ("files", self.files.into()),
            ("links", self.links.into()),
            ("sessions", self.sessions.into()),
            ("created", json!(self.created)),
            ("updated", json!(self.updated)),
        ] {
            self.saved.insert(key.into(), value);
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
                self.saved.insert(key.into(), value);
            } else {
                self.saved.remove(key);
            }
        }
        for (key, checked) in [("events", self.events), ("handed", self.handed)] {
            if self.saved.get(key).is_some_and(Value::is_array) {
                self.saved.insert(key.into(), checked.into());
            } else {
                self.saved.remove(key);
            }
        }
        for name in ["wanted", "importedAs"] {
            if self
                .saved
                .get(name)
                .is_some_and(|value| positive_integer(value).is_none())
            {
                self.saved.remove(name);
            }
        }
        for name in ["backGranted", "stays"] {
            if self.saved.get(name).is_some_and(|value| *value != true) {
                self.saved.remove(name);
            }
        }
        if self
            .saved
            .get("doneAt")
            .is_some_and(|value| !value.is_number())
        {
            self.saved.remove("doneAt");
        }
        if self
            .saved
            .get("handedBy")
            .is_some_and(|value| !value.as_str().is_some_and(owner_id))
        {
            self.saved.remove("handedBy");
        }
        if let Some(fields) = self
            .saved
            .get_mut("progress")
            .and_then(Value::as_object_mut)
        {
            fields.retain(|key, value| {
                (key == "note" && value.is_string()) || (key == "value" && value.is_number())
            });
        } else {
            self.saved.remove("progress");
        }
        if self
            .saved
            .get("source")
            .is_some_and(|source| !source["kind"].is_string() || !source["ref"].is_string())
        {
            self.saved.remove("source");
        }
        Value::Object(self.saved)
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

pub(super) fn queue_files(folder: &Path) -> Vec<PathBuf> {
    queue_files_checked(folder).unwrap_or_default()
}

pub(super) fn queue_files_checked(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut names = files::list_checked(folder)?;
    names.retain(|name| name.to_str().is_some_and(|name| name.ends_with(".json")));
    names.sort();
    Ok(names.into_iter().map(|name| folder.join(name)).collect())
}

/// An owner document is authoritative. Malformed and temporarily unreadable
/// files both stay in place; neither constitutes permission to start an empty queue.
pub(super) fn read_owner_fields(path: &Path, owner: &str) -> Result<Option<Fields>, Error> {
    let bad = || Error::Migration(format!(
        "{owner}'s Work Queue file can't be read, so nothing was changed. Its bytes are kept at {}; restore the file before trying again.",
        path.display()
    ));
    let bytes = files::read(path).map_err(|_| Error::Migration(format!(
        "{owner}'s Work Queue file can't be read just now, so nothing was changed: try again."
    )))?;
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    let value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    match QUEUE.decode(value) {
        Ok(record)
            if record.fields.get("items").and_then(Value::as_array)
                .is_some_and(|items| items.iter().all(|item| Item::identity(item).is_some())) =>
        {
            Ok(Some(record.fields))
        }
        Err(error @ format::Error::Unsupported { .. }) => Err(error.into()),
        _ => Err(bad()),
    }
}

pub(super) fn read(path: &Path, schema: ObjectFormat) -> Result<Option<Fields>, Error> {
    match schema.read(path) {
        Ok(record) => Ok(record.map(|record| record.fields)),
        Err(error @ format::Error::Unsupported { .. }) => Err(error.into()),
        Err(_) => Ok(None),
    }
}

pub(super) fn write(path: &Path, schema: ObjectFormat, fields: Fields) -> io::Result<()> {
    // (Counted before, so a read meanwhile is read again; told after, once it's there to read.)
    WRITES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    files::write_atomic(path, &serde_json::to_vec(&schema.encode(fields))?)?;
    wrote();
    Ok(())
}

/// Each Work Queue write this program made, as it's made: for what follows the queue, the copy of
/// the main's and what waits for it included (#5340).
static WRITTEN: std::sync::LazyLock<tokio::sync::watch::Sender<u64>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(0).0);

/// A queue file is written here: items are read again.
pub(super) fn wrote() {
    let count = WRITES.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    WRITTEN.send_replace(count);
}

/// Told of each Work Queue write this program makes from now.
pub(super) fn writes() -> tokio::sync::watch::Receiver<u64> {
    WRITTEN.subscribe()
}
