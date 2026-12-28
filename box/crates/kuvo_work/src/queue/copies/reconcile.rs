//! One rule for taking a copy, returning a change, and knowing it has arrived.
//! The clock belongs to the item. A write advances it past everything the writer saw,
//! even if the computer just took over from one whose clock was ahead.
//!
//! A stamp travels with what it describes. The two short checks are of that value and
//! its predecessor. In particular an earlier release can edit the value while leaving
//! the stamp alone. That edit succeeds the stamped value, even on a slow clock.

use super::files::Row;
use crate::queue::{attachments::staging::{fold, split_name}, items::notes, mentions::Index, store};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const CLOCK: &str = "revisions";
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct Stamp(i64, String, String, String);

fn check(value: &Value) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(value)[..8])
}
fn time(value: &Value) -> i64 {
    value["at"].as_f64().unwrap_or_default() as i64
}
pub(in crate::queue) fn event_time(revisions: Option<&Value>, event: &Value) -> i64 {
    revisions.and_then(|map| map[format!("h:{}", check(event))][0].as_i64()).unwrap_or_else(|| time(event))
}

fn clock(item: &Value) -> i64 {
    item[CLOCK]
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .filter_map(|v| v[0].as_i64())
        .chain(store::array(item.get("events")).iter().map(time))
        .chain([time(&item["created"]), time(&item["updated"]), time(&item["removed"])])
        .max()
        .unwrap_or_default()
}

fn fields<'a>(a: &'a Value, b: &'a Value) -> BTreeSet<&'a str> {
    [a, b]
        .into_iter()
        .flat_map(|v| [v, &v[CLOCK]])
        .flat_map(|v| v.as_object())
        .flat_map(|v| v.keys())
        .map(String::as_str)
        .filter(|key| !["n:", "e:", "h:", "c:", "f:"].iter().any(|prefix| key.starts_with(prefix)))
        .filter(|f| {
            !matches!(
                *f,
                CLOCK
                    | "id"
                    | "created"
                    | "updated"
                    | "notes"
                    | "noteSequence"
                    | "events"
                    | "mentionIndex"
                    | "offlineEdits"
            )
        })
        .collect()
}

/// Notes and their original mention bindings must move together when their order changes.
fn comments(item: &Value) -> BTreeMap<String, Value> {
    let mut result = BTreeMap::new();
    for (i, note) in store::array(item.get("notes")).iter().enumerate() {
        if !note.is_object() {
            continue;
        }
        let id = notes::id(item["id"].as_str().unwrap_or_default(), i, note);
        let mut note = note.clone();
        note["id"] = id.clone().into();
        // The displayed number can be reassigned after a fork, independently of the words.
        let number = note.as_object_mut().and_then(|n| n.remove("number"));
        let bindings = item["mentionIndex"]["notes"].get(i).cloned().unwrap_or(json!([]));
        result.insert(format!("n:{id}"), json!([note, bindings, number]));
    }
    result
}

fn words<'a>(key: &str, value: &'a Value) -> &'a Value {
    if key.starts_with("n:") { &value[0] } else { value }
}

fn set(item: &mut Value, key: &str, stamp: &Stamp) {
    item[CLOCK][key] = json!(stamp);
}

/// A first edit can fill in defaults omitted by an older writer. An untouched
/// copy has no change to send back just because it lacks those empty fields.
fn same_default(key: &str, a: &Value, b: &Value) -> bool {
    let value = if a.is_null() {
        b
    } else if b.is_null() {
        a
    } else {
        return false;
    };
    match key {
        "body" => value == "",
        "order" => value.as_f64() == Some(0.),
        "labels" | "sessions" | "links" | "files" => value.as_array().is_some_and(Vec::is_empty),
        _ => false,
    }
}

/// Called only for local changes, never to re-date a merge or a copy. No stamps at creation.
pub(in crate::queue) fn record(before: &Value, item: &mut Value, computer: &str, now: i64) {
    let at = now.max(clock(before).saturating_add(1));
    let stamp = |old: &Value, new: &Value| Stamp(at, computer.into(), check(new), check(old));
    let keys: Vec<String> = fields(before, item)
        .into_iter()
        .filter(|key| {
            let (a, b) = (&before[*key], &item[*key]);
            a != b && !same_default(key, a, b) && check(a) != check(b)
        })
        .map(str::to_owned)
        .collect();
    for key in keys {
        let change = stamp(&before[&key], &item[&key]);
        set(item, &key, &change);
    }
    // A choice can be settled without changing any item field. This also
    // covers a rebased choice whose ID differs from the original receipt.
    if before["offlineEdits"]["choices"] != item["offlineEdits"]["choices"] {
        for choice in store::array(before["offlineEdits"].get("choices")) {
            if let Some(id) = choice["id"].as_str()
                && !store::array(item["offlineEdits"].get("choices")).iter().any(|c| c["id"] == id)
            {
                item[CLOCK][format!("c:{id}")] = json!([at, computer]);
            }
        }
    }
    // A copy that still has a file taken away here doesn't bring it back.
    if before["files"] != item["files"] {
        let kept: HashSet<_> = store::array(item.get("files")).iter().map(file_id).collect();
        for id in store::array(before.get("files")).iter().map(file_id).filter(|id| !kept.contains(id)) {
            item[CLOCK][format!("f:{id}")] = json!([at, computer]);
        }
        forget_files(item);
    }
    // Binding a mention later is not an edit to the words. If two copies have
    // the same words we can share their bindings without advancing the text clock.
    if before["notes"] != item["notes"] {
        let (old, new) = (comments(before), comments(item));
        for key in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
            let (a, b) = (
                old.get(key).unwrap_or(&Value::Null),
                new.get(key).unwrap_or(&Value::Null),
            );
            // An append at capacity drops the oldest prefix by rank. It doesn't
            // delete every entry of that prefix individually.
            if b.is_null() && new.len() >= 200 {
                if let Some(map) = item.get_mut(CLOCK).and_then(Value::as_object_mut) {
                    map.remove(key);
                }
                continue;
            }
            if a[0] != b[0] {
                set(item, key, &stamp(&a[0], &b[0]));
            }
        }
    }
    // Some changes deliberately take a history line out (including automatic moves).
    // An older copy must not put it back. Lines beyond the history window age out by rank.
    if before["events"] != item["events"] {
        let prior = store::array(before.get("events"));
        let after = store::array(item.get("events"));
        let skip = if after.len() == HISTORY {
            prior.iter().position(|event| event == &after[0]).unwrap_or(0)
        } else {
            0
        };
        let mut changed = Vec::new();
        for (index, event) in prior.iter().enumerate().filter(|(_, e)| !after.contains(e)) {
            let id = check(event);
            changed.push((format!("h:{id}"), None));
            if index >= skip {
                changed.push((format!("e:{id}"), Some(json!(stamp(event, &Value::Null)))));
            }
        }
        // Dates normally order events already. After a clock goes backwards only
        // the new events need a logical position to keep them in the window.
        let previous = clock(before);
        for event in after
            .iter()
            .filter(|event| time(event) <= previous && !prior.contains(event))
        {
            changed.push((format!("h:{}", check(event)), Some(json!([at, computer]))));
        }
        for (key, value) in changed {
            if let Some(value) = value {
                item[CLOCK][key] = value;
            } else if let Some(map) = item.get_mut(CLOCK).and_then(Value::as_object_mut) {
                map.remove(&key);
            }
        }
        forget_lines(item);
    }
}

/// An item keeps its last lines of history, this many.
const HISTORY: usize = 50;

/// When each item's links were set and taken off. A link is kept in the item with the lower ID and
/// its history in the one it was set on, so it takes both items to tell. And each item's number, to
/// name it by.
#[derive(Default)]
pub(in crate::queue) struct Links {
    events: HashMap<String, Vec<Value>>,
    numbers: HashMap<String, u64>,
}

pub(in crate::queue) fn relation(event: &Value) -> Option<&str> {
    match event["kind"].as_str()? {
        "related" | "unrelated" => event["item"].as_str(),
        _ => None,
    }
}

impl Links {
    pub fn of<'a>(items: impl IntoIterator<Item = (&'a str, Option<&'a Value>, &'a [Value])>) -> Self {
        let mut links = Self::default();
        for (id, number, events) in items {
            if let Some(number) = number.and_then(Value::as_u64) {
                links.numbers.insert(id.to_owned(), number);
            }
            for event in events {
                if let Some(other) = relation(event) {
                    links.events.entry(id.min(other).to_owned()).or_default().push(event.clone());
                }
            }
        }
        links
    }

    pub fn of_rows(rows: &[Row]) -> Self {
        Self::of(rows.iter().filter_map(|row| Some((row.id()?, row.item.get("number"), store::array(row.item.get("events"))))))
    }
}

/// One of the two copies of an item.
#[derive(Clone, Copy)]
struct Side<'a> {
    item: &'a Value,
    links: &'a [Value],
    numbers: &'a HashMap<String, u64>,
}

impl<'a> Side<'a> {
    fn new(row: &'a Row, links: &'a Links) -> Self {
        Self {
            item: &row.item,
            links: row.id().and_then(|id| links.events.get(id)).map_or(&[], Vec::as_slice),
            numbers: &links.numbers,
        }
    }

    /// When a field was changed last, as far as its history says.
    fn edited(self, key: &str) -> Option<i64> {
        if key == "relations" {
            return self.links.iter().map(time).max();
        }
        let handing = matches!(key, "owner" | "handed" | "handedBy");
        let event = store::array(self.item.get("events")).iter().rev().find(|e| {
            let kind = e["kind"].as_str().unwrap_or_default();
            e["fields"].as_array().is_some_and(|list| list.iter().any(|f| f == key))
                || key.strip_prefix("n:").is_some_and(|id| e["noteId"] == id)
                || handing && kind == "handed"
                || key == "removed" && kind == "restored"
                // An item moved within its status is only in another place.
                || matches!(key, "status" | "doneAt" | "order") && kind == "done"
                || matches!(key, "status" | "doneAt") && kind == "moved" && e["from"] != e["to"]
                || key == "order" && kind == "moved"
        });
        let handed = store::array(self.item.get("handed")).last().filter(|_| handing);
        event.into_iter().chain(handed).map(time).max()
    }

    fn known(self, key: &str) -> bool {
        !self.item[CLOCK][key].is_null() || self.edited(key).is_some()
    }

    /// Up to when the field can have been changed without a trace: its history is full, and has
    /// nothing of it any more. None: it says when, or that it never was.
    fn unseen(self, key: &str) -> Option<i64> {
        let events = store::array(self.item.get("events"));
        // (No line of the history ever tells of progress, links or files.)
        let told = key.starts_with("n:") || matches!(key, "title" | "body" | "status" | "doneAt" | "order" | "priority" | "labels"
            | "due" | "assignee" | "removed");
        (told && events.len() >= HISTORY && !self.known(key)).then(|| time(&events[0]))
    }

    /// Whether this copy went on from `earlier` just as that one is. Then the other one has nothing
    /// of its own: what differs was changed here, after it.
    fn follows(self, earlier: Self) -> bool {
        let list = |item: &'a Value, key: &str| store::array(item.get(key));
        let has = |key: &str| {
            let mut here = list(self.item, key).iter();
            list(earlier.item, key).iter().all(|entry| here.any(|other| other == entry))
        };
        // Its last change is one that can be looked up here. (Not every change says what it was.)
        let changed = time(&earlier.item["updated"]);
        ["events", "notes"].iter().filter_map(|key| list(earlier.item, key).last()).chain([&earlier.item["created"]])
            .any(|last| time(last) == changed)
            && has("events") && has("notes")
            && earlier.links.iter().all(|event| self.links.contains(event))
            && earlier.item[CLOCK].as_object().into_iter().flatten()
                .filter(|(key, _)| !key.starts_with("e:") && !key.starts_with("h:"))
                .all(|(key, stamp)| {
                    let here = &self.item[CLOCK][key];
                    here == stamp || here[0].as_i64() > stamp[0].as_i64()
                })
    }

    fn version(self, key: &str, value: &Value) -> Stamp {
        let value = words(key, value);
        let hash = check(value);
        let deleted = key == "removed" && value.is_object();
        let edited = if deleted { Some(time(value)) } else { self.edited(key) };
        if let Ok(saved) = Stamp::deserialize(&self.item[CLOCK][key]) {
            if saved.2 == hash {
                return saved;
            }
            // A beta 104 writer preserved a stamp on a value it replaced.
            return Stamp(edited.unwrap_or_default().max(saved.0.saturating_add(1)), String::new(), hash, saved.2);
        }
        // An earlier release dates the row even for a change to another field.
        // Without a corresponding event we know only when the field was born.
        let at = edited.unwrap_or_else(|| time(if key.starts_with("n:") { value } else { &self.item["created"] }));
        Stamp(at, String::new(), hash, String::new())
    }
}

/// An item remembers this many of the files taken off it, the last ones.
const FILES_GONE: usize = 200;

fn forget_files(item: &mut Value) {
    let Some(map) = item.get_mut(CLOCK).and_then(Value::as_object_mut) else { return };
    let mut gone: Vec<_> = map.iter().filter(|(key, _)| key.starts_with("f:")).map(|(key, stamp)| (stamp[0].as_i64(), key.clone())).collect();
    gone.sort_unstable();
    for (_, key) in &gone[..gone.len().saturating_sub(FILES_GONE)] {
        map.remove(key);
    }
}

/// The history moved on past a line that was taken out: no older copy can bring it back.
fn forget_lines(item: &mut Value) {
    let events = store::array(item.get("events"));
    let start = events.first().filter(|_| events.len() >= HISTORY)
        .map(|event| event_time(item.get(CLOCK), event));
    let Some(map) = item.get_mut(CLOCK).and_then(Value::as_object_mut) else { return };
    if let Some(start) = start {
        map.retain(|key, stamp| !key.starts_with("e:") || stamp[0].as_i64().is_none_or(|at| at >= start));
    }
    if map.is_empty() {
        item.as_object_mut().expect("an item").remove(CLOCK);
    }
}

/// A value as a comment says it.
fn spoken(value: &Value, numbers: &HashMap<String, u64>) -> String {
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    match value {
        Value::Null => "(cleared)".to_owned(),
        Value::String(text) if text == "usr_you" => "Your own".to_owned(),
        // (A label's ID is made of its name.)
        Value::String(text) => text.strip_prefix("lbl_").map_or_else(|| text.clone(), |name| name.replace('-', " ")),
        Value::Array(all) => all.iter().map(|value| spoken(value, numbers)).collect::<Vec<_>>().join("\n"),
        Value::Object(_) => match (value["kind"].as_str(), value["item"].as_str(), value["value"].as_f64()) {
            (Some(kind), Some(item), _) => match numbers.get(item) {
                Some(number) => format!("{kind} #{number}"),
                None => format!("{kind} {item}"),
            },
            (_, _, Some(done)) => format!("{}% {}", (done * 100.).round(), value["note"].as_str().unwrap_or_default()).trim_end().to_owned(),
            _ => text("name").or_else(|| text("url")).unwrap_or_else(|| value.to_string()),
        },
        value => value.to_string(),
    }
}

/// Combined only where both texts agree. A formerly unresolved number can
/// acquire a target on either computer without replacing the other bindings.
fn bindings(winner: &Value, other: &Value) -> Value {
    if !winner.is_array() || winner.as_array().is_some_and(Vec::is_empty) {
        return other.clone();
    }
    let mut ranges = winner.clone();
    for range in ranges.as_array_mut().into_iter().flatten() {
        if range["item"].is_null()
            && let Some(found) = other.as_array().into_iter().flatten().find(|r| {
                r["item"].is_string()
                    && r["start"] == range["start"]
                    && r["end"] == range["end"]
                    && r["number"] == range["number"]
            })
        {
            *range = found.clone();
        }
    }
    ranges
}

/// `first` is the row that was changed later.
struct Merge<'a> {
    first: &'a Value,
    other: &'a Value,
    sides: (Side<'a>, Side<'a>),
    /// Whether the first went on from the other, and the other from the first.
    follows: (bool, bool),
    result: Value,
    conflicts: BTreeMap<String, Value>,
    /// The attachments of both, where each has some of its own.
    files: Option<(Value, Stamp)>,
}

/// What names one attachment of an item, whatever the item calls it since: a second one of its name
/// gets another as two copies meet.
pub(in crate::queue) fn file_id(file: &Value) -> String {
    let named = if file["named"].is_string() { &file["named"] } else { &file["name"] };
    match (&file["anchor"], &file["sha256"]) {
        (anchor @ Value::String(_), _) => check(anchor),
        (_, digest @ Value::String(_)) => check(&json!([digest, file["at"]])),
        _ => check(&json!([named, file["size"], file["at"]])),
    }
}

/// Whether any attachment was taken off this item, and whether this one was.
pub(in crate::queue) fn files_taken(item: &Value) -> bool {
    item[CLOCK].as_object().is_some_and(|map| map.keys().any(|key| key.starts_with("f:")))
}

pub(in crate::queue) fn file_taken(item: &Value, file: &Value) -> bool {
    let id = file_id(file);
    item[CLOCK][format!("f:{id}")].is_array() && !store::array(item.get("files")).iter().any(|file| file_id(file) == id)
}

/// The attachments of both, without those that either took away (`gone`): each is a file someone put
/// there, not another version of one field. Two of one name are both kept, the second under a new one.
fn both_files(won: &Value, lost: &Value, gone: impl Fn(&str) -> bool) -> Value {
    let mut files: Vec<Value> = Vec::new();
    let mut names = HashSet::new();
    let ids: HashSet<_> = store::array(Some(won)).iter().map(file_id).collect();
    let others = store::array(Some(lost)).iter().filter(|file| !ids.contains(&file_id(file)));
    for file in store::array(Some(won)).iter().chain(others) {
        let Some(name) = file["name"].as_str().filter(|_| !gone(&file_id(file))) else { continue };
        let mut file = file.clone();
        if !names.insert(fold(name)) {
            let (stem, extension) = split_name(name);
            let free = (2..).map(|number| format!("{stem} {number}{extension}")).find(|name| names.insert(fold(name))).expect("a free name");
            // (Without a digest it's found on a disk only by the name it has there.)
            if !file["sha256"].is_string() && !file["named"].is_string() {
                file["named"] = name.into();
            }
            file["name"] = free.into();
        }
        files.push(file);
    }
    files.into()
}

impl Merge<'_> {
    // A version chain is a sequence of bases for three-way edits. Interleaving
    // two forks would invent edits between their snapshots. Keep the current
    // chain (an unknown base asks for a refresh), but reconcile the decisions,
    // proposals and addition receipts independently of the row's date.
    fn offline_edits(&mut self) {
        let (a, b) = (&self.first["offlineEdits"], &self.other["offlineEdits"]);
        for (key, stamp) in self.other[CLOCK].as_object().into_iter().flatten() {
            if key.starts_with("c:") || key.starts_with("f:") {
                let prior = &self.result[CLOCK][key];
                if (stamp[0].as_i64(), stamp[1].as_str()) > (prior[0].as_i64(), prior[1].as_str()) {
                    self.result[CLOCK][key] = stamp.clone();
                }
            }
        }
        forget_files(&mut self.result);
        if a == b || !b.is_object() {
            return;
        }
        if !a.is_object() {
            self.result["offlineEdits"] = b.clone();
            return;
        }
        let closed = |item: &Value| {
            let edits = &item["offlineEdits"];
            let active: HashSet<_> = store::array(edits.get("choices")).iter()
                .filter_map(|c| c["id"].as_str()).collect();
            // A beta writer can close a proposal without writing a tombstone.
            // Its creating receipt proves this branch had actually seen it.
            store::array(edits.get("receipts")).iter()
                .flat_map(|r| store::array(r["decision"].get("choices")))
                .filter_map(Value::as_str)
                .filter(|id| !active.contains(id))
                .map(str::to_owned).collect::<HashSet<_>>()
        };
        let mut settled = closed(self.first);
        settled.extend(closed(self.other));
        let mut receipts = HashSet::new();
        let mut choices = HashSet::new();
        let mut remembered = Vec::new();
        let mut proposed = Vec::new();
        let mut additions = serde_json::Map::new();
        // Keep an already combined list in its existing order on replay.
        let mut sources = [a, b];
        sources.sort_by_key(|e| std::cmp::Reverse(store::array(e.get("receipts")).len()));
        for edits in sources {
            for r in store::array(edits.get("receipts")) {
                if receipts.insert(r["decision"]["operation"].as_str()) {
                    remembered.push(r);
                }
            }
            for choice in store::array(edits.get("choices")) {
                if let Some(id) = choice["id"].as_str()
                    && !settled.contains(id) && self.result[CLOCK][format!("c:{id}")].is_null()
                    && choices.insert(id)
                {
                    proposed.push(choice);
                }
            }
            for (key, digest) in edits["additions"].as_object().into_iter().flatten() {
                additions.entry(key.clone()).or_insert_with(|| digest.clone());
            }
        }
        let edits = &mut self.result["offlineEdits"];
        edits["choices"] = json!(proposed);
        edits["receipts"] = json!(remembered);
        edits["additions"] = additions.into();
    }

    /// Whether the other's value is the one set last: a stamped replacement of a value always
    /// follows it, and a copy that went on from the other one has the later value of everything.
    /// Else the later date wins, and where none is known, the row that was changed later.
    fn takes_other(&self, key: &str, a: &Value, b: &Value, left: &Stamp, right: &Stamp) -> bool {
        if let Some(take) = crate::queue::items::session_links::later_author(key, a, b) {
            return take;
        }
        let same = left.2 == right.2;
        if left.3.is_empty() != right.3.is_empty() && (same || left.3 == right.2 || right.3 == left.2) {
            return !right.3.is_empty();
        }
        if same || !left.3.is_empty() && !right.3.is_empty() {
            return right > left;
        }
        let (first, other) = self.sides;
        // Setting a link or a number doesn't date the row. Nobody is known to have taken it off.
        if matches!(key, "relations" | "number") && !first.known(key) && !other.known(key) && a.is_null() != b.is_null() {
            return a.is_null();
        }
        match self.follows {
            (false, true) if left.3.is_empty() => return true,
            (true, false) if right.3.is_empty() => return false,
            _ => {}
        }
        let unseen = |side: Side, value: &Value, against: &Value, stamp: &Stamp| {
            // A comment that isn't there may never have been. An item that isn't deleted was brought
            // back only where that deletion could be known: its stamp would have come along.
            let can = if key == "removed" { value.is_null() && stamp.3.is_empty() }
                else { !key.starts_with("n:") || !value.is_null() && !against.is_null() };
            side.unseen(key).filter(|_| can)
        };
        match (unseen(first, a, b, right), unseen(other, b, a, left)) {
            (Some(_), Some(_)) => false,
            (Some(until), None) => right.0 > until,
            (None, Some(until)) => left.0 <= until,
            (None, None) => right.0 > left.0,
        }
    }

    /// Picks one field. What loses can still be read in the item.
    fn choose(&mut self, key: &str, a: &Value, b: &Value) -> bool {
        if same_default(key, a, b) && self.first[CLOCK][key].is_null() && self.other[CLOCK][key].is_null() {
            return false;
        }
        let (first, other) = self.sides;
        let (left, right) = (first.version(key, a), other.version(key, b));
        let take = self.takes_other(key, a, b, &left, &right);
        let (mut won, lost, new, old) = if take { (right, left, b, a) } else { (left, right, a, b) };
        let (loser, follows) = if take { (first, self.follows.1) } else { (other, self.follows.0) };
        let known = loser.known(key);
        // A value the winning copy itself went on from was replaced there. It didn't lose.
        let replaced = won.3 == lost.2 || follows && (key != "relations" || known);
        let conflict = won.2 != lost.2 && !replaced && (!old.is_null() || known);
        if conflict && won.3.is_empty() {
            // Remember the decision: what it was made by goes with time.
            won.0 = won.0.max(lost.0.saturating_add(1));
            won.3.clone_from(&lost.2);
        }
        if !won.3.is_empty() || !lost.3.is_empty() {
            // An unstamped field of an old writer may win by its edit event. Keeping
            // the losing stamp would turn it into another edit on every merge.
            set(&mut self.result, key, &won);
        }
        if key == "files" {
            // (Where nothing conflicts, what either took away still goes.)
            let both = both_files(new, if conflict { old } else { &Value::Null }, |id| [self.first, self.other].iter().any(|item| !item[CLOCK][format!("f:{id}")].is_null()));
            if store::array(Some(&both)) != store::array(Some(new)) {
                let at = won.0.max(lost.0).saturating_add(1);
                self.files = Some((both.clone(), Stamp(at, String::new(), check(&both), won.2)));
            }
            return take;
        }
        let comment = key.starts_with("n:");
        let readable = if comment {
            // (A comment deleted as it was stays deleted.)
            a[0]["text"] != b[0]["text"] && (known || !new.is_null())
        } else {
            matches!(
                key,
                "title"
                    | "body"
                    | "status"
                    | "priority"
                    | "labels"
                    | "due"
                    | "assignee"
                    | "progress"
                    | "links"
                    | "relations"
                    | "source"
                    | "owner"
            )
        };
        if conflict && readable {
            let (name, value) = match key {
                _ if comment => ("comment", &old[0]["text"]),
                "owner" => ("queue", old),
                "relations" => ("link", old),
                key => (key, old),
            };
            let text = spoken(value, loser.numbers);
            let id = format!("recovered-{}", check(&json!([key, lost])));
            let note = json!({"id":id,"by":{"user":true},"at":won.0,
                "text":format!("Two copies had different edits. Kuvo kept the later one. The other {name} was\n\n{text}")});
            self.conflicts.insert(format!("n:{id}"), json!([note, [], null]));
        }
        take
    }

    fn history(&mut self) {
        let mut entries = BTreeMap::new();
        for item in [self.first, self.other] {
            for (key, stamp) in item[CLOCK]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| k.starts_with("e:") || k.starts_with("h:"))
            {
                if stamp[0].as_i64() > self.result[CLOCK][key][0].as_i64() {
                    self.result[CLOCK][key] = stamp.clone();
                }
            }
            for event in store::array(item.get("events")) {
                entries.insert(check(event), event);
            }
        }
        entries.retain(|id, _| self.result[CLOCK].get(format!("e:{id}")).is_none());
        if !entries.is_empty() || self.result["events"].is_array() {
            let mut events: Vec<_> = entries.into_iter().collect();
            events.sort_by_cached_key(|(id, event)| {
                let corrected = &self.result[CLOCK][format!("h:{id}")];
                (
                    corrected[0].as_i64().unwrap_or_else(|| time(event)),
                    corrected[1].as_str().unwrap_or_default().to_owned(),
                )
            });
            let skip = events.len().saturating_sub(HISTORY);
            for (_, event) in &events[..skip] {
                crate::queue::items::session_links::retire(&mut self.result, event);
            }
            if let Some(map) = self.result.get_mut(CLOCK).and_then(Value::as_object_mut) {
                map.retain(|k, _| {
                    k.strip_prefix("h:")
                        .is_none_or(|id| events[skip..].iter().any(|(kept, _)| kept == id))
                });
            }
            self.result["events"] = json!(
                events
                    .into_iter()
                    .skip(skip)
                    .map(|(_, event)| event)
                    .collect::<Vec<_>>()
            );
            forget_lines(&mut self.result);
        }
    }

    fn notes(&mut self, body: &Value) {
        let (left, right) = (comments(self.first), comments(self.other));
        let mut keys: BTreeSet<_> = left.keys().chain(right.keys()).collect();
        for item in [self.first, self.other] {
            keys.extend(
                item[CLOCK]
                    .as_object()
                    .into_iter()
                    .flat_map(|v| v.keys())
                    .filter(|k| k.starts_with("n:")),
            );
        }
        let mut kept = BTreeMap::new();
        for key in keys {
            let a = left.get(key).unwrap_or(&Value::Null);
            let b = right.get(key).unwrap_or(&Value::Null);
            let (value, other) = if self.choose(key, a, b) { (b, a) } else { (a, b) };
            if !value.is_null() {
                let mut note = value.clone();
                if a[0]["text"] == b[0]["text"] {
                    note[1] = bindings(&value[1], &other[1]);
                }
                // (A note is only ever given a higher number: the higher one was given later.)
                note[2] = json!(value[2].as_u64().max(other[2].as_u64()));
                kept.insert(key.clone(), note);
            }
        }
        for (key, entry) in std::mem::take(&mut self.conflicts) {
            if self.result[CLOCK].get(&key).is_none() {
                kept.entry(key).or_insert(entry);
            }
        }
        let mut entries: Vec<_> = kept.into_values().collect();
        entries.sort_by_cached_key(|n| {
            (
                n[2].as_u64().unwrap_or(u64::MAX),
                time(&n[0]),
                n[0]["id"].as_str().unwrap_or_default().to_owned(),
            )
        });
        let mut high = [self.first, self.other]
            .into_iter()
            .filter_map(|i| i["noteSequence"].as_u64())
            .chain(entries.iter().filter_map(|n| n[2].as_u64()))
            .max()
            .unwrap_or_default();
        let mut used = HashSet::new();
        let mut notes = Vec::new();
        let mut ranges = Vec::new();
        let mut entries: Vec<_> = entries.into_iter().map(|entry| {
            let number = entry[2].as_u64().filter(|n| used.insert(*n)).unwrap_or_else(|| {
                high = high.saturating_add(1);
                high
            });
            (number, entry)
        }).collect();
        // In the order they have from now on, so the same merge again changes nothing.
        entries.sort_by_key(|(number, _)| *number);
        let skip = entries.len().saturating_sub(200);
        for (number, entry) in entries.into_iter().skip(skip) {
            let mut note = entry[0].clone();
            note["number"] = number.into();
            notes.push(note);
            ranges.push(entry[1].clone());
        }
        if !notes.is_empty() || self.result["notes"].is_array() {
            self.result["notes"] = notes.into();
        }
        if high > 0 {
            self.result["noteSequence"] = high.into();
        }
        if self.first["mentionIndex"].is_object() || self.other["mentionIndex"].is_object() {
            let text = if self.first["body"] == self.other["body"] {
                bindings(&self.first["mentionIndex"]["body"], &self.other["mentionIndex"]["body"])
            } else {
                body["mentionIndex"]["body"].clone()
            };
            let body = serde_json::from_value(text).unwrap_or_default();
            let ranges = serde_json::from_value(ranges.into()).unwrap_or_default();
            self.result["mentionIndex"] = json!(Index::from_ranges(body, ranges));
        }
    }
}

/// Two copies of an item, with nothing else of the queues they're from. (`a` as in `join_in`.)
pub(in crate::queue) fn join(a: &Row, b: &Row) -> Row {
    let links = [a, b].map(|row| Links::of_rows(std::slice::from_ref(row)));
    join_in((a, &links[0]), (b, &links[1]))
}

/// Two copies of an item, each with the links of the queue it's from. `a` is of the main's queue, or
/// what this computer goes on with: it wins where nothing at all says which one is later.
pub(in crate::queue) fn join_in(a: (&Row, &Links), b: (&Row, &Links)) -> Row {
    if a.0.item == b.0.item && a.0.owner == b.0.owner && b.0.made.is_empty() {
        return a.0.clone();
    }
    let rank = |row: &Row| (row.changed_at() as i64, clock(&row.item));
    let (later, earlier) = if rank(a.0) >= rank(b.0) { (a, b) } else { (b, a) };
    let (first, other) = (later.0, earlier.0);
    let sides = (Side::new(first, later.1), Side::new(other, earlier.1));
    // (Where each has all of the other's and the same date, neither went on: they differ in what
    // no history tells of.)
    let follows = match (sides.0.follows(sides.1), sides.1.follows(sides.0)) {
        (true, true) if rank(first) == rank(other) => (false, false),
        one => one,
    };
    let mut merge = Merge {
        first: &first.item,
        other: &other.item,
        sides,
        follows,
        result: first.item.clone(),
        conflicts: Default::default(),
        files: None,
    };
    let mut body = &first.item;
    for key in fields(&first.item, &other.item).into_iter().filter(|key| *key != "owner") {
        if merge.choose(key, &first.item[key], &other.item[key]) {
            if key == "body" {
                body = &other.item;
            }
            if let Some(value) = other.item.get(key) {
                merge.result[key] = value.clone();
            } else {
                merge.result.as_object_mut().unwrap().remove(key);
            }
        }
    }
    if let Some((both, stamp)) = merge.files.take() {
        merge.result["files"] = both;
        set(&mut merge.result, "files", &stamp);
    }
    // (Whose it is counts, also where a row doesn't repeat it.)
    let owner = if merge.choose("owner", &json!(first.owner), &json!(other.owner)) { &other.owner } else { &first.owner };
    if merge.result.get("owner").is_some() || owner != &first.owner {
        merge.result["owner"] = owner.as_str().into();
    }
    let changed = |prefix: &str| {
        [&first.item, &other.item].into_iter().any(|item| {
            item[CLOCK]
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys())
                .any(|key| key.starts_with(prefix) && first.item[CLOCK][key] != other.item[CLOCK][key])
        })
    };
    if first.item["events"] != other.item["events"] || changed("e:") || changed("h:") {
        merge.history();
    }
    if first.item["notes"] != other.item["notes"]
        || first.item["mentionIndex"] != other.item["mentionIndex"]
        || !merge.conflicts.is_empty()
        || changed("n:")
    {
        merge.notes(body);
    }
    merge.offline_edits();
    let mut made = a.0.made.clone();
    made.extend(b.0.made.iter().cloned());
    made.sort();
    made.dedup();
    Row {
        owner: owner.clone(),
        item: merge.result,
        made,
    }
}
