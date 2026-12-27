//! An item as its rows: what grows in one has a row for each entry, so a change writes the entries it
//! changes and none of the others. Everyone else has the item whole: it's taken apart as it's saved
//! and put together as it's read, exactly as it was.
//!
//! - `note` and `event` (its history): one row each. `n` says their order and has gaps, so one that
//!   comes between two others moves neither.
//! - `mention`: where a note names other items, by its note's `n`, and at 0 the description. A text
//!   that names none has no row. An index that isn't of the item's own texts stays whole in `item`.
//! - `part`: the description, and each entry of the other lists (`LISTS`) and maps (`MAPS`).
//! - `version` and `said`: the copies an offline client's edits start from. A field that changed has
//!   a row in `said` from that version (`n`) on, without a value where it's gone.
//! - `item`: the rest. An empty list is in it, and one that isn't there is in neither.

use super::{Item, Tables, damaged, number, parsed, text};
use crate::{
    attachment_changes,
    diff::{OpKind, edits},
    format::Fields,
    sqlite::Error,
};
use rusqlite::{OptionalExtension, params, types::ValueRef};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) const TABLES: &str = "
    CREATE TABLE note (
        place TEXT NOT NULL, item TEXT NOT NULL, n INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (place, item, n)) WITHOUT ROWID;
    CREATE TABLE event (
        place TEXT NOT NULL, item TEXT NOT NULL, n INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (place, item, n)) WITHOUT ROWID;
    CREATE TABLE mention (
        place TEXT NOT NULL, item TEXT NOT NULL, n INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (place, item, n)) WITHOUT ROWID;
    CREATE TABLE part (
        place TEXT NOT NULL, item TEXT NOT NULL, field TEXT NOT NULL, key NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (place, item, field, key)) WITHOUT ROWID;
    CREATE TABLE version (
        place TEXT NOT NULL, item TEXT NOT NULL, n INTEGER NOT NULL, json TEXT NOT NULL,
        PRIMARY KEY (place, item, n)) WITHOUT ROWID;
    CREATE TABLE said (
        place TEXT NOT NULL, item TEXT NOT NULL, field TEXT NOT NULL, n INTEGER NOT NULL, json TEXT,
        PRIMARY KEY (place, item, field, n)) WITHOUT ROWID;";

const OF_AN_ITEM: [&str; 6] = ["note", "event", "mention", "part", "version", "said"];

const BODY: &str = "body";
const NOTES: &str = "notes";
const EVENTS: &str = "events";
const MENTIONS: &str = "mentionIndex";
const OFFLINE: &str = "offlineEdits";
const VERSIONS: &str = "versions";

/// Lists with an entry a row in `part`, by the name of their field, or `field.name` of one within it.
const LISTS: [&str; 7] = ["files", "links", "sessions", "handed", "relations", "offlineEdits.choices", "offlineEdits.receipts"];
/// The same for maps, by the entry's name.
const MAPS: [&str; 2] = ["revisions", "offlineEdits.additions"];

/// What `item` has in place of a mention index that's in `mention`: one that stays is in a list.
const APART: u8 = 1;

/// How far apart entries are put, for those that come between them later.
const APART_BY: i64 = 1 << 20;

/// A list's entries by their place in it.
type Entries = Vec<(i64, String)>;

fn within<'a>(item: &'a mut Fields, field: &'static str) -> Option<(&'a mut Fields, &'static str)> {
    match field.split_once('.') {
        Some((outer, name)) => Some((item.get_mut(outer)?.as_object_mut()?, name)),
        None => Some((item, field)),
    }
}

/// Takes a field out of the item where it's one that's kept apart.
fn taken(item: &mut Fields, field: &'static str, apart: impl Fn(&Value) -> bool) -> Option<Value> {
    let (fields, name) = within(item, field)?;
    fields.get(name).filter(|value| apart(value))?;
    fields.shift_remove(name)
}

fn full_list(value: &Value) -> bool {
    value.as_array().is_some_and(|entries| !entries.is_empty())
}

fn texts(value: Option<Value>) -> Result<Vec<String>, Error> {
    value.as_ref().and_then(Value::as_array).into_iter().flatten().map(text).collect()
}

/// The items named by these ranges, each once, as an index lists them.
fn targets<'a>(texts: impl Iterator<Item = &'a Value>) -> Value {
    let mut seen = BTreeSet::new();
    texts.filter_map(Value::as_array).flatten().filter_map(|range| range["item"].as_str())
        .filter(|id| seen.insert(*id)).collect()
}

/// The ranges in the description and in each note, where the index is one of just these texts.
fn ranges(index: &Value, notes: usize) -> Option<Vec<&Value>> {
    let fields = index.as_object().filter(|fields| fields.len() == 3)?;
    let of_notes = fields.get("notes")?.as_array().filter(|of_notes| of_notes.len() == notes)?;
    let all: Vec<_> = std::iter::once(fields.get("body")?).chain(of_notes).collect();
    (all.iter().all(|ranges| ranges.is_array()) && *fields.get("targets")? == targets(all.iter().copied())).then_some(all)
}

/// Where the entries of a list go that was `was`: their places, those of it that are free now, and
/// which entries aren't there as they are.
struct Arranged {
    places: Vec<i64>,
    gone: Vec<i64>,
    changed: Vec<usize>,
}

fn arranged(was: &[(i64, String)], now: &[String]) -> Arranged {
    let afresh = || {
        let places: Vec<i64> = (1..=now.len() as i64).map(|at| at * APART_BY).collect();
        let gone = was.iter().map(|(place, _)| *place).filter(|place| places.binary_search(place).is_err()).collect();
        Arranged { places, gone, changed: (0..now.len()).collect() }
    };
    let (before, after): (Vec<&str>, Vec<&str>) = (was.iter().map(|(_, text)| text.as_str()).collect(), now.iter().map(String::as_str).collect());
    let mut done = Arranged { places: Vec::with_capacity(now.len()), gone: Vec::new(), changed: Vec::new() };
    let (mut old, mut last) = (was.iter().map(|(place, _)| *place), 0);
    let (mut free, mut added) = (Vec::new(), 0);
    let ops = edits(&before, &after);
    for op in ops.iter().map(|op| Some(op.kind)).chain([None]) {
        match op {
            Some(OpKind::Removed) => free.extend(old.next()),
            Some(OpKind::Added) => added += 1,
            // (An entry that stays, or the end: what's new before it takes the places that are free
            // there, and then ones in between.)
            Some(OpKind::Same) | None => {
                let next = op.and_then(|_| old.next());
                let mut free = std::mem::take(&mut free).into_iter();
                let reused: Vec<i64> = free.by_ref().take(added).collect();
                done.gone.extend(free);
                let begin = reused.last().copied().unwrap_or(last);
                let between = (added - reused.len()) as i64;
                let apart = next.map_or(APART_BY, |next| (next - begin) / (between + 1));
                if between > 0 && apart == 0 { return afresh(); }
                done.changed.extend(done.places.len()..done.places.len() + added);
                done.places.extend(reused);
                done.places.extend((1..=between).map(|at| begin + at * apart));
                done.places.extend(next);
                last = done.places.last().copied().unwrap_or(last);
                added = 0;
            }
        }
    }
    done
}

/// Whose rows: an item in a place.
#[derive(Clone, Copy)]
struct Of<'a>(&'a str, &'a str);

/// Where a list is: in a table of its own, or in `part` under its name.
#[derive(Clone, Copy)]
enum List {
    Table(&'static str),
    Part(&'static str),
}

impl Tables<'_> {
    /// A place's items, by queue and then ID.
    pub fn items(&self, place: &str) -> Result<Vec<Item>, Error> {
        let mut all = Vec::new();
        self.visit_items(place, |id, item| all.push((id, item)))?;
        all.sort_unstable_by(|(a, left), (b, right)| (&left.owner, a).cmp(&(&right.owner, b)));
        Ok(all.into_iter().map(|(_, item)| item).collect())
    }

    /// Read in ID order, joining only a short run of items to their notes and history at
    /// once. All the tables have the same (place, item) prefix. One scan of each, in the
    /// caller's read transaction, without a second whole queue while building a view.
    pub fn visit_items(&self, place: &str, mut visit: impl FnMut(String, Item)) -> Result<(), Error> {
        let mut query = self.0.prepare_cached("SELECT id, owner, json FROM item WHERE place = ?1 ORDER BY id")?;
        let mut rows = query.query([place])?;
        loop {
            let mut items = Vec::new();
            while items.len() < 64 {
                let Some(row) = rows.next()? else { break };
                items.push((row.get(0)?, row.get(1)?, parsed(read(row.get_ref(2)?)?, "item")?, Apart::default()));
            }
            if items.is_empty() { return Ok(()); }
            self.join_items(place, items, &mut visit)?;
        }
    }

    fn join_items(&self, place: &str, mut items: Vec<(String, String, Value, Apart)>, visit: &mut impl FnMut(String, Item)) -> Result<(), Error> {
        let at: HashMap<_, _> = items.iter().enumerate().map(|(index, (id, ..))| (id.clone(), index)).collect();
        let first = items.first().unwrap().0.clone();
        let last = items.last().unwrap().0.clone();
        let (first, last) = (first.as_str(), last.as_str());
        for table in ["note", "event", "mention", "version"] {
            let mut query = self.0.prepare_cached(&format!("SELECT item, n, json FROM {table} WHERE place = ?1 AND item BETWEEN ?2 AND ?3 ORDER BY item, n"))?;
            let mut rows = query.query([place, first, last])?;
            while let Some(row) = rows.next()? {
                let Some((.., apart)) = at.get(read(row.get_ref(0)?)?).map(|at| &mut items[*at]) else { continue };
                let entry = (row.get(1)?, parsed(read(row.get_ref(2)?)?, "item")?);
                match table {
                    "note" => apart.notes.push(entry),
                    "event" => apart.events.push(entry.1),
                    "mention" => _ = apart.mentions.insert(entry.0, entry.1),
                    _ => apart.versions.push(entry),
                }
            }
        }
        let mut query = self.0.prepare_cached("SELECT item, field, key, json FROM part WHERE place = ?1 AND item BETWEEN ?2 AND ?3 ORDER BY item, field, key")?;
        let mut rows = query.query([place, first, last])?;
        while let Some(row) = rows.next()? {
            let Some((.., apart)) = at.get(read(row.get_ref(0)?)?).map(|at| &mut items[*at]) else { continue };
            let entry = parsed(read(row.get_ref(3)?)?, "item")?;
            let field = read(row.get_ref(1)?)?;
            match row.get_ref(2)? {
                ValueRef::Text(_) => {
                    apart.maps.entry(field.into()).or_default().insert(row.get(2)?, entry);
                }
                _ => apart.lists.entry(field.into()).or_default().push(entry),
            }
        }
        let mut query = self.0.prepare_cached("SELECT item, field, n, json FROM said WHERE place = ?1 AND item BETWEEN ?2 AND ?3 ORDER BY item, field, n")?;
        let mut rows = query.query([place, first, last])?;
        while let Some(row) = rows.next()? {
            let Some((.., apart)) = at.get(read(row.get_ref(0)?)?).map(|at| &mut items[*at]) else { continue };
            let value = match row.get_ref(3)? {
                ValueRef::Null => None,
                value => Some(parsed(read(value)?, "item")?),
            };
            apart.said.entry(row.get(1)?).or_default().push((row.get(2)?, value));
        }
        for (id, owner, json, apart) in items {
            visit(id, Item { owner, json: apart.together(json)? });
        }
        Ok(())
    }

    /// Saves an item as it is now: the rows that aren't as they were, and nothing where all are.
    pub fn put_item(&self, place: &str, owner: &str, item: &Fields) -> Result<(), Error> {
        let id = item.get("id").and_then(Value::as_str).ok_or_else(|| damaged("item"))?;
        self.put_rows(Of(place, id), owner, item)
    }

    fn put_rows(&self, of: Of<'_>, owner: &str, item: &Fields) -> Result<(), Error> {
        let mut rest = item.clone();
        let mut was = self.parts(of)?;
        let notes = texts(taken(&mut rest, NOTES, full_list))?;
        let notes = self.put_list(of, List::Table("note"), &self.entries(of, "note")?, &notes)?;
        let events = texts(taken(&mut rest, EVENTS, full_list))?;
        self.put_list(of, List::Table("event"), &self.entries(of, "event")?, &events)?;
        self.put_mentions(of, &mut rest, &notes)?;
        self.put_versions(of, &mut rest)?;
        let body = taken(&mut rest, BODY, |body| body.as_str().is_some_and(|body| !body.is_empty()));
        let body: Vec<_> = body.iter().map(text).collect::<Result<_, _>>()?;
        self.put_list(of, List::Part(BODY), &was.lists.remove(BODY).unwrap_or_default(), &body)?;
        for field in LISTS {
            let entries = texts(taken(&mut rest, field, full_list))?;
            self.put_list(of, List::Part(field), &was.lists.remove(field).unwrap_or_default(), &entries)?;
        }
        for field in MAPS {
            let entries = taken(&mut rest, field, |map| map.as_object().is_some_and(|map| !map.is_empty()));
            self.put_map(of, field, was.maps.remove(field).unwrap_or_default(), entries.as_ref().and_then(Value::as_object))?;
        }
        let field = |name: &str| item.get(name).unwrap_or(&Value::Null);
        let json = serde_json::to_string(&rest).map_err(std::io::Error::other)?;
        let kept = self.0.prepare_cached("SELECT owner = ?3 AND json = ?4 FROM item WHERE place = ?1 AND id = ?2")?
            .query_row(params![of.0, of.1, owner, json], |row| row.get::<_, bool>(0)).optional()?;
        if kept != Some(true) {
            attachment_changes::publishing_until_saved(json.as_bytes());
            self.0.prepare_cached(
                "INSERT INTO item (place, id, owner, number, status, removed, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (place, id) DO UPDATE SET owner = excluded.owner, number = excluded.number,
                    status = excluded.status, removed = excluded.removed, json = excluded.json",
            )?.execute(params![
                of.0, of.1, owner, number(field("number")), field("status").as_str(), !field("removed").is_null(), json,
            ])?;
        }
        Ok(())
    }

    pub fn remove_item(&self, place: &str, id: &str) -> Result<(), Error> {
        self.0.prepare_cached("DELETE FROM item WHERE place = ?1 AND id = ?2")?.execute([place, id])?;
        for table in OF_AN_ITEM {
            self.0.prepare_cached(&format!("DELETE FROM {table} WHERE place = ?1 AND item = ?2"))?.execute([place, id])?;
        }
        Ok(())
    }

    fn entries(&self, of: Of<'_>, table: &'static str) -> Result<Entries, Error> {
        let mut query = self.0.prepare_cached(&format!("SELECT n, json FROM {table} WHERE place = ?1 AND item = ?2 ORDER BY n"))?;
        Ok(query.query_map([of.0, of.1], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?)
    }

    fn parts(&self, of: Of<'_>) -> Result<Parts, Error> {
        let mut query = self.0.prepare_cached("SELECT field, key, json FROM part WHERE place = ?1 AND item = ?2 ORDER BY field, key")?;
        let mut rows = query.query([of.0, of.1])?;
        let mut parts = Parts::default();
        while let Some(row) = rows.next()? {
            let (field, json) = (row.get(0)?, row.get(2)?);
            match row.get_ref(1)? {
                ValueRef::Text(_) => _ = parts.maps.entry(field).or_default().insert(row.get(1)?, json),
                _ => parts.lists.entry(field).or_default().push((row.get(1)?, json)),
            }
        }
        Ok(parts)
    }

    /// The places its entries have now.
    fn put_list(&self, of: Of<'_>, list: List, was: &[(i64, String)], now: &[String]) -> Result<Vec<i64>, Error> {
        let arranged = arranged(was, now);
        for n in arranged.gone { self.remove_entry(of, list, n)?; }
        for at in arranged.changed { self.put_entry(of, list, arranged.places[at], &now[at])?; }
        Ok(arranged.places)
    }

    fn put_entry(&self, of: Of<'_>, list: List, n: i64, json: &str) -> Result<(), Error> {
        attachment_changes::publishing_until_saved(json.as_bytes());
        match list {
            List::Table(table) => self.0.prepare_cached(&format!(
                "INSERT INTO {table} (place, item, n, json) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO UPDATE SET json = excluded.json",
            ))?.execute(params![of.0, of.1, n, json])?,
            List::Part(field) => self.0.prepare_cached(PUT_PART)?.execute(params![of.0, of.1, field, n, json])?,
        };
        Ok(())
    }

    fn remove_entry(&self, of: Of<'_>, list: List, n: i64) -> Result<(), Error> {
        match list {
            List::Table(table) => self.0.prepare_cached(&format!("DELETE FROM {table} WHERE place = ?1 AND item = ?2 AND n = ?3"))?.execute(params![of.0, of.1, n])?,
            List::Part(field) => self.0.prepare_cached(REMOVE_PART)?.execute(params![of.0, of.1, field, n])?,
        };
        Ok(())
    }

    fn put_map(&self, of: Of<'_>, field: &'static str, mut was: BTreeMap<String, String>, now: Option<&Fields>) -> Result<(), Error> {
        for (key, value) in now.into_iter().flatten() {
            let json = text(value)?;
            if was.remove(key).as_ref() != Some(&json) {
                attachment_changes::publishing_until_saved(json.as_bytes());
                self.0.prepare_cached(PUT_PART)?.execute(params![of.0, of.1, field, key, json])?;
            }
        }
        for key in was.into_keys() {
            self.0.prepare_cached(REMOVE_PART)?.execute(params![of.0, of.1, field, key])?;
        }
        Ok(())
    }

    fn put_mentions(&self, of: Of<'_>, rest: &mut Fields, notes: &[i64]) -> Result<(), Error> {
        let mut now = BTreeMap::new();
        if let Some(index) = rest.get_mut(MENTIONS) {
            if let Some(all) = ranges(index, notes.len()) {
                for (n, ranges) in std::iter::once(&0).chain(notes).zip(all) {
                    if full_list(ranges) { now.insert(*n, text(ranges)?); }
                }
                *index = APART.into();
            } else {
                *index = json!([index.take()]);
            }
        }
        for (n, was) in self.entries(of, "mention")? {
            match now.get(&n) {
                Some(json) if *json == was => _ = now.remove(&n),
                Some(_) => {}
                None => self.remove_entry(of, List::Table("mention"), n)?,
            }
        }
        now.iter().try_for_each(|(n, json)| self.put_entry(of, List::Table("mention"), *n, json))
    }

    fn put_versions(&self, of: Of<'_>, rest: &mut Fields) -> Result<(), Error> {
        let versions = rest.get_mut(OFFLINE).and_then(Value::as_object_mut).and_then(|offline| {
            offline.get(VERSIONS)?.as_array().filter(|all| !all.is_empty() && all.iter().all(|version| version["fields"].is_object()))?;
            offline.shift_remove(VERSIONS)
        });
        let mut heads = Vec::new();
        let mut now: BTreeMap<String, Vec<Option<String>>> = BTreeMap::new();
        let versions = versions.map_or_else(Vec::new, |versions| match versions { Value::Array(all) => all, _ => Vec::new() });
        for (at, mut version) in versions.into_iter().enumerate() {
            let fields = version.as_object_mut().and_then(|version| version.shift_remove("fields"));
            for (field, value) in fields.as_ref().and_then(Value::as_object).into_iter().flatten() {
                let values = now.entry(field.clone()).or_default();
                values.resize(at, None);
                values.push(Some(text(value)?));
            }
            heads.push(text(&version)?);
        }
        let places = self.put_list(of, List::Table("version"), &self.entries(of, "version")?, &heads)?;

        let mut query = self.0.prepare_cached("SELECT field, n, json FROM said WHERE place = ?1 AND item = ?2 ORDER BY field, n")?;
        let mut rows = query.query([of.0, of.1])?;
        let mut was: BTreeMap<String, Vec<(i64, Option<String>)>> = BTreeMap::new();
        while let Some(row) = rows.next()? { was.entry(row.get(0)?).or_default().push((row.get(1)?, row.get(2)?)); }
        for field in was.keys().chain(now.keys()).collect::<BTreeSet<_>>() {
            let was = was.get(field).map(Vec::as_slice).unwrap_or_default();
            let values = now.get(field).map(Vec::as_slice).unwrap_or_default();
            // From which version on it has which value: only where that's another one.
            let mut from: BTreeMap<i64, Option<&String>> = BTreeMap::new();
            let mut last = None;
            for (at, place) in places.iter().enumerate() {
                let value = values.get(at).and_then(Option::as_ref);
                if value != last { from.insert(*place, value); }
                last = value;
            }
            // (The oldest version left has what an older one said, where that hasn't changed since.)
            if let Some(first) = places.first()
                && let Some((n, value)) = was.iter().rev().find(|(n, _)| n <= first)
                && value.is_some() && from.get(first) == Some(&value.as_ref())
            {
                from.remove(first);
                from.insert(*n, value.as_ref());
            }
            for (n, value) in was {
                if from.get(n) == Some(&value.as_ref()) {
                    from.remove(n);
                } else if !from.contains_key(n) {
                    self.0.prepare_cached("DELETE FROM said WHERE place = ?1 AND item = ?2 AND field = ?3 AND n = ?4")?.execute(params![of.0, of.1, field, n])?;
                }
            }
            for (n, value) in from {
                attachment_changes::publishing_until_saved(value.map_or(&[], |value| value.as_bytes()));
                self.0.prepare_cached(
                    "INSERT INTO said (place, item, field, n, json) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO UPDATE SET json = excluded.json",
                )?.execute(params![of.0, of.1, field, n, value])?;
            }
        }
        Ok(())
    }

    /// COMPAT(0.8.0-beta.104): [review 2027-01-26] an item's one text, as version 1 kept it,
    /// becomes its rows. All of them do in the transaction that makes the tables, or none:
    /// cut off, without room or with an item that can't be read, the database stays as it was.
    /// It goes after 0.8.0's first update, when no computer updates from that release.
    pub(super) fn take_apart(&self) -> Result<(), Error> {
        attachment_changes::saving(|| {
            let mut query = self.0.prepare("SELECT place, id FROM item")?;
            let all = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<Vec<(String, String)>, _>>()?;
            for (place, id) in &all {
                let (owner, json): (String, String) = self.0.prepare_cached("SELECT owner, json FROM item WHERE place = ?1 AND id = ?2")?
                    .query_row([place, id], |row| Ok((row.get(0)?, row.get(1)?)))?;
                // (Something else than an item was never shown: it stays as it is.)
                if let Value::Object(item) = parsed(&json, "item")? { self.put_rows(Of(place, id), &owner, &item)?; }
            }
            Ok(())
        })
    }
}

const PUT_PART: &str = "INSERT INTO part (place, item, field, key, json) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO UPDATE SET json = excluded.json";
const REMOVE_PART: &str = "DELETE FROM part WHERE place = ?1 AND item = ?2 AND field = ?3 AND key = ?4";

fn read(value: ValueRef<'_>) -> Result<&str, Error> {
    value.as_str().map_err(|_| damaged("item"))
}

/// What `part` has of an item, as text.
#[derive(Default)]
struct Parts {
    lists: HashMap<String, Entries>,
    maps: HashMap<String, BTreeMap<String, String>>,
}

/// What an item has in rows of its own.
#[derive(Default)]
struct Apart {
    notes: Vec<(i64, Value)>,
    events: Vec<Value>,
    mentions: BTreeMap<i64, Value>,
    lists: BTreeMap<String, Vec<Value>>,
    maps: BTreeMap<String, Fields>,
    versions: Vec<(i64, Value)>,
    said: BTreeMap<String, Vec<(i64, Option<Value>)>>,
}

impl Apart {
    /// The whole item, from what `item` has of it.
    fn together(mut self, json: Value) -> Result<Value, Error> {
        let Value::Object(mut item) = json else { return Ok(json) };
        if let Some(index) = item.get_mut(MENTIONS) {
            *index = match index.take() {
                Value::Array(mut whole) if whole.len() == 1 => whole.remove(0),
                apart if apart == APART => {
                    let mut ranges = |n: &i64| self.mentions.remove(n).unwrap_or_else(|| json!([]));
                    let (body, notes) = (ranges(&0), self.notes.iter().map(|(n, _)| ranges(n)).collect::<Vec<_>>());
                    let targets = targets(std::iter::once(&body).chain(&notes));
                    json!({"body":body,"notes":notes,"targets":targets})
                }
                _ => return Err(damaged("item")),
            };
        }
        if !self.notes.is_empty() {
            item.insert(NOTES.into(), self.notes.into_iter().map(|(_, note)| note).collect());
        }
        if !self.events.is_empty() { item.insert(EVENTS.into(), self.events.into()); }
        if let Some(body) = self.lists.remove(BODY).and_then(|mut body| body.pop()) { item.insert(BODY.into(), body); }
        for field in LISTS {
            if let Some(entries) = self.lists.remove(field) { put_back(&mut item, field, entries.into())?; }
        }
        for field in MAPS {
            if let Some(entries) = self.maps.remove(field) { put_back(&mut item, field, entries.into())?; }
        }
        if !self.versions.is_empty() {
            let mut versions = Vec::with_capacity(self.versions.len());
            for (n, mut version) in self.versions {
                let mut fields = Fields::new();
                for (field, values) in &self.said {
                    if let Some((_, Some(value))) = values.iter().rev().find(|(from, _)| *from <= n) { fields.insert(field.clone(), value.clone()); }
                }
                version.as_object_mut().ok_or_else(|| damaged("item"))?.insert("fields".into(), fields.into());
                versions.push(version);
            }
            item.get_mut(OFFLINE).and_then(Value::as_object_mut).ok_or_else(|| damaged("item"))?.insert(VERSIONS.into(), versions.into());
        }
        Ok(item.into())
    }
}

fn put_back(item: &mut Fields, field: &'static str, value: Value) -> Result<(), Error> {
    let (fields, name) = within(item, field).ok_or_else(|| damaged("item"))?;
    fields.insert(name.into(), value);
    Ok(())
}

#[cfg(test)]
mod tests;
