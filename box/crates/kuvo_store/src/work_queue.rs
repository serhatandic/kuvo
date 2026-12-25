//! The Work Queue's database (`run/work-queue/queue.db`): everything a computer keeps of the list
//! but its attachments. The running Kuvo is its only writer, through one connection (`Database`).
//! Setup can read it without one (`read`).
//!
//! An item is one row with its exact JSON, its notes, history and links included: other computers
//! compare a digest of those bytes.

use crate::{format::Fields, sqlite};
pub use sqlite::Error;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

pub const FILE: &str = "run/work-queue/queue.db";
pub const FAMILY: &str = "Work Queue";
const BUSY: Duration = Duration::from_secs(3);

/// This computer's own items: on the main, the whole list.
pub const OWN: &str = "own";
/// The copy of the main computer's items.
pub const COPY: &str = "copy";

/// How many of the main's last changes are kept, and how much of them at most: a computer that lacks
/// more than that gets the whole list.
const STEPS_KEPT: i64 = 2_000;
const STEP_BYTES: i64 = 4_000_000;
/// How many go in before those too many are taken out.
const STEPS_TRIMMED: i64 = 32;

const STEPS: &[fn(&Connection) -> rusqlite::Result<()>] = &[|db| {
    db.execute_batch(
        "CREATE TABLE item (
            place TEXT NOT NULL, id TEXT NOT NULL, owner TEXT NOT NULL,
            number INTEGER, status TEXT, removed INTEGER NOT NULL, json TEXT NOT NULL,
            PRIMARY KEY (place, id));
         CREATE TABLE change (
            kind TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL,
            PRIMARY KEY (kind, id)) WITHOUT ROWID;
         CREATE TABLE receipt (
            kind TEXT NOT NULL, id TEXT NOT NULL, digest TEXT NOT NULL, answer TEXT, at INTEGER,
            PRIMARY KEY (kind, id)) WITHOUT ROWID;
         CREATE INDEX receipt_at ON receipt (kind, at);
         CREATE TABLE made (
            id TEXT PRIMARY KEY, item TEXT NOT NULL, answer TEXT, at INTEGER NOT NULL) WITHOUT ROWID;
         CREATE INDEX made_at ON made (at);
         CREATE TABLE step (n INTEGER PRIMARY KEY, mark TEXT NOT NULL, json TEXT);
         CREATE INDEX step_mark ON step (mark);
         CREATE TABLE fence (
            kind TEXT NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL,
            PRIMARY KEY (kind, id)) WITHOUT ROWID;
         CREATE TABLE state (name TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;",
    )
}];

/// What `change` keeps, by `kind`.
pub mod change {
    /// Made here for the main while it's away.
    pub const TO_MAIN: &str = "to-main";
    /// What became of an item added under a temporary ID.
    pub const OUTCOME: &str = "outcome";
    /// A request forwarded to another computer, and its answer.
    pub const FORWARD: &str = "forward";
    pub const ANSWER: &str = "answer";
    /// An edit made in the app from an earlier revision, and what became of it.
    pub const EDIT: &str = "edit";
}

/// The names `state` keeps its records under.
pub mod state {
    pub const LABELS: &str = "labels";
    pub const NUMBERS: &str = "numbers";
    /// How far this computer's copy goes, and of whose list.
    pub const COPY: &str = "copy";
    /// How far the main counted its own changes.
    pub const MAIN: &str = "main";
    /// This computer's own items went to the main.
    pub const MOVED: &str = "moved";
    /// Other computers' items taken in here.
    pub const TAKEN: &str = "taken";
    pub const OPENED: &str = "opened";
    pub const HANDED: &str = "handed";
    /// What's known of issues and pull requests on GitHub.
    pub const GITHUB: &str = "github";
    pub const GITHUB_ACCOUNT: &str = "github-account";
    /// A computer on an older version told of its own items: `peer:<key>`.
    pub const PEER: &str = "peer:";
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fence {
    Deleted,
    Departed,
}

impl Fence {
    fn name(self) -> &'static str {
        match self {
            Self::Deleted => "deleted",
            Self::Departed => "departed",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub owner: String,
    pub json: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Receipt {
    pub digest: String,
    /// None while its outcome isn't known, or once its answer was let go (`at` is set then).
    pub answer: Option<Value>,
    pub at: Option<i64>,
}

/// A change of an item that another computer asked for and may send again: saved with the change
/// itself, on the main and, as the change goes to them, on the others, one of which may be the main
/// by then.
#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    /// The item it was made on.
    pub item: String,
    /// What it answered, on the computer that made it.
    pub answer: Option<Value>,
    pub at: i64,
}

/// The tables, on any connection: inside `Database::write` all of it is one transaction.
pub struct Tables<'a>(&'a Connection);

fn damaged(what: &str) -> sqlite::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("The Work Queue's database has an unreadable {what}.")).into()
}

fn parsed(text: &str, what: &str) -> Result<Value, sqlite::Error> {
    serde_json::from_str(text).map_err(|_| damaged(what))
}

fn text(value: &Value) -> Result<String, sqlite::Error> {
    Ok(serde_json::to_string(value).map_err(io::Error::other)?)
}

impl Tables<'_> {
    /// A place's items, by queue and then ID.
    pub fn items(&self, place: &str) -> Result<Vec<Item>, sqlite::Error> {
        let mut query = self.0.prepare_cached("SELECT owner, json FROM item WHERE place = ?1 ORDER BY owner, id")?;
        let mut rows = query.query([place])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            items.push(Item { owner: row.get(0)?, json: parsed(row.get_ref(1)?.as_str().map_err(|_| damaged("item"))?, "item")? });
        }
        Ok(items)
    }

    /// The places with items beside `OWN` and `COPY`: rows for a main that hasn't taken them yet.
    pub fn other_places(&self) -> Result<Vec<String>, sqlite::Error> {
        let mut query = self.0.prepare_cached("SELECT DISTINCT place FROM item WHERE place NOT IN (?1, ?2)")?;
        let places = query.query_map([OWN, COPY], |row| row.get(0))?.collect::<Result<_, _>>()?;
        Ok(places)
    }

    pub fn put_item(&self, place: &str, owner: &str, item: &Fields) -> Result<(), sqlite::Error> {
        let field = |name: &str| item.get(name).unwrap_or(&Value::Null);
        let id = field("id").as_str().ok_or_else(|| damaged("item"))?;
        self.0.prepare_cached(
            "INSERT INTO item (place, id, owner, number, status, removed, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (place, id) DO UPDATE SET owner = excluded.owner, number = excluded.number,
                status = excluded.status, removed = excluded.removed, json = excluded.json",
        )?.execute(params![
            place, id, owner, number(field("number")), field("status").as_str(), !field("removed").is_null(),
            serde_json::to_string(item).map_err(io::Error::other)?,
        ])?;
        Ok(())
    }

    pub fn remove_item(&self, place: &str, id: &str) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("DELETE FROM item WHERE place = ?1 AND id = ?2")?.execute([place, id])?;
        Ok(())
    }

    /// The highest number an item of this computer's own has.
    pub fn highest_number(&self) -> Result<u64, sqlite::Error> {
        let high: Option<i64> = self.0.query_row("SELECT max(number) FROM item WHERE place = ?1", [OWN], |row| row.get(0))?;
        Ok(high.and_then(|high| u64::try_from(high).ok()).unwrap_or_default())
    }

    pub fn has_items(&self, place: &str) -> Result<bool, sqlite::Error> {
        Ok(self.0.query_row("SELECT EXISTS (SELECT 1 FROM item WHERE place = ?1)", [place], |row| row.get(0))?)
    }

    /// The changes of a kind, by ID.
    pub fn changes(&self, kind: &str) -> Result<Vec<(String, Value)>, sqlite::Error> {
        let mut query = self.0.prepare_cached("SELECT id, json FROM change WHERE kind = ?1 ORDER BY id")?;
        let rows = query.query_map([kind], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(|(id, json)| Ok((id, parsed(&json, "waiting change")?))).collect()
    }

    pub fn change(&self, kind: &str, id: &str) -> Result<Option<Value>, sqlite::Error> {
        self.0.prepare_cached("SELECT json FROM change WHERE kind = ?1 AND id = ?2")?
            .query_row([kind, id], |row| row.get::<_, String>(0)).optional()?
            .map(|json| parsed(&json, "waiting change")).transpose()
    }

    pub fn put_change(&self, kind: &str, id: &str, json: &Value) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("INSERT INTO change (kind, id, json) VALUES (?1, ?2, ?3) ON CONFLICT (kind, id) DO UPDATE SET json = excluded.json")?
            .execute(params![kind, id, text(json)?])?;
        Ok(())
    }

    pub fn remove_change(&self, kind: &str, id: &str) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("DELETE FROM change WHERE kind = ?1 AND id = ?2")?.execute([kind, id])?;
        Ok(())
    }

    pub fn receipt(&self, kind: &str, id: &str) -> Result<Option<Receipt>, sqlite::Error> {
        let row = self.0.prepare_cached("SELECT digest, answer, at FROM receipt WHERE kind = ?1 AND id = ?2")?
            .query_row([kind, id], |row| Ok((row.get(0)?, row.get::<_, Option<String>>(1)?, row.get(2)?))).optional()?;
        row.map(|(digest, answer, at)| Ok(Receipt { digest, answer: answer.map(|json| parsed(&json, "receipt")).transpose()?, at })).transpose()
    }

    pub fn put_receipt(&self, kind: &str, id: &str, receipt: &Receipt) -> Result<(), sqlite::Error> {
        self.0.prepare_cached(
            "INSERT INTO receipt (kind, id, digest, answer, at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (kind, id) DO UPDATE SET digest = excluded.digest, answer = excluded.answer, at = excluded.at",
        )?.execute(params![kind, id, receipt.digest, receipt.answer.as_ref().map(text).transpose()?, receipt.at])?;
        Ok(())
    }

    pub fn remove_receipt(&self, kind: &str, id: &str) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("DELETE FROM receipt WHERE kind = ?1 AND id = ?2")?.execute([kind, id])?;
        Ok(())
    }

    /// Lets go of the answers given before `before`. Their IDs and digests stay for good, so a
    /// retry that comes later still is refused rather than made again.
    pub fn let_answers_go(&self, kind: &str, before: i64) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("UPDATE receipt SET answer = NULL WHERE kind = ?1 AND at < ?2 AND answer IS NOT NULL")?.execute(params![kind, before])?;
        Ok(())
    }

    /// Takes out the receipts of a kind kept until before `until`.
    pub fn remove_receipts_before(&self, kind: &str, until: i64) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("DELETE FROM receipt WHERE kind = ?1 AND at < ?2")?.execute(params![kind, until])?;
        Ok(())
    }

    /// A change made under `id` (its operation's short hash).
    pub fn made(&self, id: &str) -> Result<Option<Made>, sqlite::Error> {
        let row = self.0.prepare_cached("SELECT item, answer, at FROM made WHERE id = ?1")?
            .query_row([id], |row| Ok((row.get(0)?, row.get::<_, Option<String>>(1)?, row.get(2)?))).optional()?;
        row.map(|(item, answer, at)| Ok(Made { item, answer: answer.map(|json| parsed(&json, "receipt")).transpose()?, at })).transpose()
    }

    /// Each change made: its ID and its item, oldest first.
    pub fn all_made(&self) -> Result<Vec<(String, String)>, sqlite::Error> {
        let mut query = self.0.prepare_cached("SELECT id, item FROM made ORDER BY at, id")?;
        let made = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?;
        Ok(made)
    }

    /// (One made again only for its answer keeps its time.)
    pub fn put_made(&self, id: &str, made: &Made) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("INSERT INTO made (id, item, answer, at) VALUES (?1, ?2, ?3, ?4) ON CONFLICT (id) DO UPDATE SET answer = coalesce(excluded.answer, answer)")?
            .execute(params![id, made.item, made.answer.as_ref().map(text).transpose()?, made.at])?;
        Ok(())
    }

    pub fn remove_made_before(&self, at: i64) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("DELETE FROM made WHERE at < ?1")?.execute([at])?;
        Ok(())
    }

    /// Keeps a change of the list, which brought it from `before` to `mark`. Where the last one kept
    /// didn't bring it to `before`, those kept lead nowhere: they go.
    pub fn put_step(&self, before: &str, mark: &str, json: &Value) -> Result<(), sqlite::Error> {
        let last: Option<String> = self.0.prepare_cached("SELECT mark FROM step ORDER BY n DESC LIMIT 1")?.query_row([], |row| row.get(0)).optional()?;
        let mut put = self.0.prepare_cached("INSERT INTO step (mark, json) VALUES (?1, ?2)")?;
        if last.as_deref() != Some(before) {
            self.0.prepare_cached("DELETE FROM step")?.execute([])?;
            put.execute(params![before, None::<String>])?;
        }
        let n = put.insert(params![mark, text(json)?])?;
        if n % STEPS_TRIMMED == 0 {
            // (The oldest one left is where a computer can go on from: its own change isn't needed.)
            self.0.prepare_cached(
                "DELETE FROM step WHERE n < (SELECT min(n) FROM (
                    SELECT n, row_number() OVER newest AS kept, sum(length(json)) OVER newest AS bytes FROM step WINDOW newest AS (ORDER BY n DESC)
                 ) WHERE kept = 1 OR (kept <= ?1 AND coalesce(bytes, 0) <= ?2))",
            )?.execute([STEPS_KEPT, STEP_BYTES])?;
        }
        Ok(())
    }

    /// The changes since the list was at `mark`, oldest first. None: that's not known here.
    pub fn steps_since(&self, mark: &str) -> Result<Option<Vec<Value>>, sqlite::Error> {
        let Some(n) = self.0.prepare_cached("SELECT n FROM step WHERE mark = ?1 ORDER BY n DESC LIMIT 1")?
            .query_row([mark], |row| row.get::<_, i64>(0)).optional()? else { return Ok(None) };
        let mut query = self.0.prepare_cached("SELECT json FROM step WHERE n > ?1 ORDER BY n")?;
        let steps = query.query_map([n], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        steps.iter().map(|json| parsed(json, "change")).collect::<Result<_, _>>().map(Some)
    }

    pub fn fence(&self, kind: Fence, id: &str) -> Result<Option<Value>, sqlite::Error> {
        self.0.prepare_cached("SELECT json FROM fence WHERE kind = ?1 AND id = ?2")?
            .query_row([kind.name(), id], |row| row.get::<_, String>(0)).optional()?
            .map(|json| parsed(&json, "record of a deleted item")).transpose()
    }

    pub fn put_fence(&self, kind: Fence, id: &str, json: &Value) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("INSERT INTO fence (kind, id, json) VALUES (?1, ?2, ?3) ON CONFLICT (kind, id) DO UPDATE SET json = excluded.json")?
            .execute(params![kind.name(), id, text(json)?])?;
        Ok(())
    }

    pub fn states(&self) -> Result<Vec<(String, Value)>, sqlite::Error> {
        let mut query = self.0.prepare_cached("SELECT name, json FROM state ORDER BY name")?;
        let rows = query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(|(name, json)| Ok((name, parsed(&json, "record")?))).collect()
    }

    pub fn state(&self, name: &str) -> Result<Option<Value>, sqlite::Error> {
        self.0.prepare_cached("SELECT json FROM state WHERE name = ?1")?
            .query_row([name], |row| row.get::<_, String>(0)).optional()?
            .map(|json| parsed(&json, "record")).transpose()
    }

    pub fn put_state(&self, name: &str, json: &Value) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("INSERT INTO state (name, json) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET json = excluded.json")?
            .execute(params![name, text(json)?])?;
        Ok(())
    }

    pub fn remove_state(&self, name: &str) -> Result<(), sqlite::Error> {
        self.0.prepare_cached("DELETE FROM state WHERE name = ?1")?.execute([name])?;
        Ok(())
    }
}

fn number(number: &Value) -> Option<i64> {
    number.as_i64().or_else(|| number.as_f64().filter(|number| number.fract() == 0.0).map(|number| number as i64))
        .filter(|number| *number > 0)
}

/// The running Kuvo's one connection to a home's Work Queue, opened when it's first used.
pub struct Database {
    path: PathBuf,
    connection: Mutex<Option<Connection>>,
}

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<Database>>>> = LazyLock::new(Default::default);

fn guard<T>(kept: &Mutex<T>) -> MutexGuard<'_, T> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Database {
    /// The same one for everything in this program that uses `home`.
    pub fn of(home: &Path) -> Arc<Self> {
        Self::at(home.join(FILE))
    }

    pub fn at(path: PathBuf) -> Arc<Self> {
        let mut open = guard(&OPEN);
        if let Some(database) = open.get(&path).and_then(Weak::upgrade) {
            return database;
        }
        open.retain(|_, database| database.strong_count() > 0);
        let database = Arc::new(Self { path: path.clone(), connection: Mutex::new(None) });
        open.insert(path, Arc::downgrade(&database));
        database
    }

    pub fn read<T, E: From<sqlite::Error>>(&self, read: impl FnOnce(&Tables<'_>) -> Result<T, E>) -> Result<T, E> {
        let mut kept = guard(&self.connection);
        read(&Tables(self.connected(&mut kept)?))
    }

    /// All that `write` does is saved together once it answers, or none of it.
    pub fn write<T, E: From<sqlite::Error>>(&self, write: impl FnOnce(&Tables<'_>) -> Result<T, E>) -> Result<T, E> {
        let mut kept = guard(&self.connection);
        let done = (|| {
            let transaction = self.connected(&mut kept)?
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(sqlite::Error::from)?;
            let done = write(&Tables(&transaction))?;
            // (Another Kuvo reads the queue after it claims the home: none of this comes after that.)
            crate::fence::check().map_err(sqlite::Error::from)?;
            #[cfg(debug_assertions)]
            stop_for_test("before-commit");
            transaction.commit().map_err(sqlite::Error::from)?;
            #[cfg(debug_assertions)]
            stop_for_test("after-commit");
            Ok(done)
        })();
        if done.is_err() {
            // (A failed commit leaves nothing to go on from: the next use opens it afresh.)
            *kept = None;
        }
        done
    }

    fn connected<'a>(&self, kept: &'a mut Option<Connection>) -> Result<&'a mut Connection, sqlite::Error> {
        if kept.is_none() {
            crate::files::create_private_dirs(crate::files::parent(&self.path)?)?;
            *kept = Some(sqlite::open_wal(&self.path, BUSY, FAMILY, STEPS)?);
        }
        Ok(kept.as_mut().expect("just opened"))
    }
}

/// Ends this process at a named point of a save, as a crash would, where a test asks for it:
/// `KUVO_TEST_QUEUE_STOP=<point>:<how many times it's reached first>`.
#[cfg(debug_assertions)]
fn stop_for_test(point: &str) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: LazyLock<Option<(String, usize)>> = LazyLock::new(|| {
        let asked = std::env::var("KUVO_TEST_QUEUE_STOP").ok()?;
        let (point, times) = asked.split_once(':')?;
        Some((point.to_owned(), times.parse().ok()?))
    });
    static REACHED: AtomicUsize = AtomicUsize::new(0);
    if let Some((wanted, times)) = &*ASKED
        && wanted == point
        && REACHED.fetch_add(1, Ordering::SeqCst) == *times
    {
        std::process::abort();
    }
}

static NUMBERS: LazyLock<tokio::sync::watch::Sender<u64>> = LazyLock::new(|| tokio::sync::watch::channel(0).0);

/// Told after each change of the numbers given out that this program saved.
pub fn numbers() -> tokio::sync::watch::Receiver<u64> {
    NUMBERS.subscribe()
}

pub fn notify_numbers() {
    NUMBERS.send_modify(|count| *count = count.wrapping_add(1));
}

/// Reads a home's Work Queue as it was last saved, whether or not Kuvo runs there. None: it has
/// none, or it's just being made and nothing is saved in it yet.
pub fn read<T, E: From<sqlite::Error>>(home: &Path, read: impl FnOnce(&Tables<'_>) -> Result<T, E>) -> Result<Option<T>, E> {
    let path = home.join(FILE);
    if !path.try_exists().map_err(sqlite::Error::from)? {
        return Ok(None);
    }
    let connection = sqlite::open_index(&path, BUSY)?;
    if checked(&connection)? == 0 {
        return Ok(None);
    }
    let transaction = connection.unchecked_transaction().map_err(sqlite::Error::from)?;
    read(&Tables(&transaction)).map(Some)
}

/// Its version: 0 until its tables are there, as both are saved together.
fn checked(connection: &Connection) -> Result<u32, sqlite::Error> {
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(crate::format::check_version(FAMILY, Some(&Value::from(version)), 1, STEPS.len() as u32)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, number: u64) -> Fields {
        // (Its fields out of order, and one no version knows.)
        json!({"title": "Sow", "id": id, "zebra": {"b": 1, "a": 2.5}, "number": number, "status": "todo"}).as_object().unwrap().clone()
    }

    #[test]
    fn an_item_comes_back_as_the_same_bytes() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::of(home.path());
        let saved = item("wqi_a", 7);
        database.write(|tables| tables.put_item(OWN, "usr_you", &saved)).unwrap();
        let kept = database.read(|tables| tables.items(OWN)).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(serde_json::to_string(&kept[0].json).unwrap(), serde_json::to_string(&saved).unwrap());
        assert_eq!(read(home.path(), |tables| tables.highest_number()).unwrap(), Some(7));
    }

    #[test]
    fn a_change_that_fails_leaves_nothing_of_itself() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::of(home.path());
        database.write(|tables| tables.put_item(OWN, "usr_you", &item("wqi_a", 1))).unwrap();
        let failed: Result<(), sqlite::Error> = database.write(|tables| {
            tables.put_item(OWN, "usr_you", &item("wqi_b", 2))?;
            tables.put_state(state::OPENED, &json!({"at": 1}))?;
            Err(damaged("test"))
        });
        assert!(failed.is_err());
        assert_eq!(database.read(|tables| tables.items(OWN)).unwrap().len(), 1);
        assert_eq!(database.read(|tables| tables.state(state::OPENED)).unwrap(), None);
    }

    #[test]
    fn a_receipt_keeps_its_id_and_digest_after_its_answer_goes() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::of(home.path());
        let receipt = |at| Receipt { digest: "same".into(), answer: Some(json!({"text": "Added"})), at: Some(at) };
        database.write(|tables| {
            tables.put_receipt("tool", "old", &receipt(10))?;
            tables.put_receipt("tool", "new", &receipt(30))?;
            tables.let_answers_go("tool", 20)
        }).unwrap();
        let kept = |id: &str| database.read(|tables| tables.receipt("tool", id)).unwrap();
        assert_eq!(kept("old"), Some(Receipt { digest: "same".into(), answer: None, at: Some(10) }));
        assert_eq!(kept("new"), Some(receipt(30)));
    }

    /// Each change is kept with where the list was after it, so a computer gets exactly those it
    /// lacks. What's kept has an end, and starts again where the list came to be in another way.
    #[test]
    fn the_changes_since_a_place_are_all_there_or_none_are() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::at(home.path().join("queue.db"));
        let since = |mark: &str| database.read(|tables| tables.steps_since(mark)).unwrap()
            .map(|steps| steps.iter().map(|step| step["n"].as_i64().unwrap()).collect::<Vec<_>>());
        let put = |before: i64, n: i64, long: usize| database.write(|tables| {
            tables.put_step(&before.to_string(), &n.to_string(), &json!({"n":n,"text":"a".repeat(long)}))
        }).unwrap();
        assert_eq!(since("0"), None);
        (1..=3).for_each(|n| put(n - 1, n, 1));
        assert_eq!((since("0"), since("2"), since("3")), (Some(vec![1, 2, 3]), Some(vec![3]), Some(vec![])));
        put(9, 10, 1);
        assert_eq!((since("3"), since("9"), since("10")), (None, Some(vec![10]), Some(vec![])), "the whole list came in between");
        (11..=2_400).for_each(|n| put(n - 1, n, 1));
        assert_eq!(since("9"), None, "too long ago");
        assert_eq!(since("500").unwrap().len(), 1_900);
        (2_401..=2_440).for_each(|n| put(n - 1, n, 500_000));
        assert_eq!(since("2400"), None, "too much");
        assert_eq!(since("2436").unwrap().len(), 4);
    }

    #[test]
    fn what_was_made_keeps_its_answer_and_goes_with_time() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::of(home.path());
        let made = |answer: Option<&str>, at| Made { item: "wqi_a".into(), answer: answer.map(|text| json!(text)), at };
        database.write(|tables| {
            tables.put_made("old", &made(Some("old"), 10))?;
            tables.put_made("new", &made(Some("answered"), 30))?;
            // The same change again, as another computer sends it: without the answer.
            tables.put_made("new", &made(None, 40))?;
            tables.remove_made_before(20)
        }).unwrap();
        assert_eq!(database.read(|tables| tables.all_made()).unwrap(), [("new".to_owned(), "wqi_a".to_owned())]);
        assert_eq!(database.read(|tables| tables.made("old")).unwrap(), None);
        assert_eq!(database.read(|tables| tables.made("new")).unwrap(), Some(made(Some("answered"), 30)));
    }

    #[test]
    fn no_database_is_none_and_a_damaged_or_newer_one_is_an_error() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read(home.path(), |tables| tables.has_items(OWN)).unwrap(), None);
        assert!(!home.path().join(FILE).exists(), "reading makes none");
        let path = home.path().join(FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"not a database at all, only some words that are long enough").unwrap();
        assert!(read(home.path(), |tables| tables.has_items(OWN)).is_err());
        assert!(Database::of(home.path()).read(|tables| tables.items(OWN)).is_err());
        std::fs::remove_file(&path).unwrap();
        let newer = Connection::open(&path).unwrap();
        newer.pragma_update(None, "user_version", 99).unwrap();
        drop(newer);
        assert!(matches!(
            Database::of(home.path()).read(|tables| tables.items(OWN)),
            Err(sqlite::Error::Format(crate::format::Error::Unsupported { .. }))
        ));
    }

    #[test]
    fn one_just_being_made_reads_as_none_until_its_tables_are_saved() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // As `sqlite::open_wal` makes it: the file is there first, then its tables and version at once.
        let mut making = Connection::open(&path).unwrap();
        let tables = making.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).unwrap();
        assert_eq!(read(home.path(), |tables| tables.has_items(OWN)).unwrap(), None);
        STEPS.iter().for_each(|step| step(&tables).unwrap());
        assert_eq!(read(home.path(), |tables| tables.has_items(OWN)).unwrap(), None);
        tables.pragma_update(None, "user_version", STEPS.len() as u32).unwrap();
        tables.commit().unwrap();
        assert_eq!(read(home.path(), |tables| tables.has_items(OWN)).unwrap(), Some(false));
    }

    #[test]
    fn a_reader_beside_the_running_kuvo_sees_only_whole_changes() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::of(home.path());
        database.write(|tables| tables.put_item(OWN, "usr_you", &item("wqi_a", 1))).unwrap();
        database.write(|tables| {
            tables.put_item(OWN, "usr_you", &item("wqi_b", 2))?;
            assert_eq!(read(home.path(), |tables| Ok::<_, sqlite::Error>(tables.items(OWN)?.len()))?, Some(1));
            Ok::<_, sqlite::Error>(())
        }).unwrap();
        assert_eq!(read(home.path(), |tables| Ok::<_, sqlite::Error>(tables.items(OWN)?.len())).unwrap(), Some(2));
    }
}
