//! One rule for taking a copy, returning a change, and knowing it has arrived.
//! The clock belongs to the item. A write advances it past everything the writer saw,
//! even if the computer just took over from one whose clock was ahead.
//!
//! A stamp travels with what it describes. The two short checks are of that value and
//! its predecessor. In particular an earlier release can edit the value while leaving
//! the stamp alone. That edit succeeds the stamped value, even on a slow clock.

use super::files::Row;
use crate::queue::{items::notes, mentions::Index, store};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

const CLOCK: &str = "revisions";
#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct Stamp(i64, String, String, String);

fn check(value: &Value) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(value)[..8])
}
fn time(value: &Value) -> i64 {
    value["at"].as_f64().unwrap_or_default() as i64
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
        .filter(|key| !["n:", "e:", "h:", "c:"].iter().any(|prefix| key.starts_with(prefix)))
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
        let skip = if after.len() == 50 {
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
    }
}

fn last_edit<'a>(item: &'a Value, key: &str) -> Option<&'a Value> {
    store::array(item.get("events")).iter().rev().find(|e| {
        e["fields"].as_array().is_some_and(|list| list.iter().any(|f| f == key))
            || key == "status" && matches!(e["kind"].as_str(), Some("moved" | "done"))
            || key.strip_prefix("n:").is_some_and(|id| e["noteId"] == id)
    })
}

fn version(item: &Value, key: &str, value: &Value) -> Stamp {
    let value = words(key, value);
    let hash = check(value);
    if let Ok(saved) = Stamp::deserialize(&item[CLOCK][key]) {
        if saved.2 == hash {
            return saved;
        }
        // A beta 104 writer preserved a stamp on a value it replaced.
        let edited = if key == "removed" { time(value) } else { last_edit(item, key).map(time).unwrap_or_default() };
        return Stamp(edited.max(saved.0.saturating_add(1)), String::new(), hash, saved.2);
    }
    let event = last_edit(item, key);
    let at = if let Some(event) = event {
        time(event)
    } else if key.starts_with("n:") {
        time(value)
    } else if key == "removed" && value.is_object() {
        time(value)
    } else {
        // An earlier release dates the row even for a change to another field.
        // Without a corresponding event we know only when the field was born.
        time(&item["created"])
    };
    Stamp(at, String::new(), hash, String::new())
}

/// A beta 104 restore unsets `removed` without leaving a field stamp. A later
/// write to the live item proves it was live after this unstamped deletion.
/// Use that evidence only to order this pair, never as another field's edit
/// time. Remember the successor of this particular deletion even when both
/// writers predate stamps. A permanent deletion is handled before this merge.
fn legacy_restore(live: &Value, deleted: &Value, version: &mut Stamp, removal: &Stamp) {
    if live["removed"].is_null() && deleted["removed"].is_object()
        && live[CLOCK]["removed"].is_null() && deleted[CLOCK]["removed"].is_null()
        && time(&live["updated"]) > time(&deleted["removed"])
    {
        version.0 = removal.0.saturating_add(1);
        version.3 = removal.2.clone();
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

struct Merge<'a> {
    first: &'a Value,
    other: &'a Value,
    result: Value,
    conflicts: BTreeMap<String, Value>,
}

impl Merge<'_> {
    // A version chain is a sequence of bases for three-way edits. Interleaving
    // two forks would invent edits between their snapshots. Keep the current
    // chain (an unknown base asks for a refresh), but reconcile the decisions,
    // proposals and addition receipts independently of the row's date.
    fn offline_edits(&mut self) {
        let (a, b) = (&self.first["offlineEdits"], &self.other["offlineEdits"]);
        for (key, stamp) in self.other[CLOCK].as_object().into_iter().flatten() {
            if key.starts_with("c:") {
                let prior = &self.result[CLOCK][key];
                if (stamp[0].as_i64(), stamp[1].as_str()) > (prior[0].as_i64(), prior[1].as_str()) {
                    self.result[CLOCK][key] = stamp.clone();
                }
            }
        }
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

    /// Pick one field. A stamped replacement of the other value always follows it.
    fn choose(&mut self, key: &str, a: &Value, b: &Value) -> bool {
        if same_default(key, a, b) && self.first[CLOCK][key].is_null() && self.other[CLOCK][key].is_null() {
            return false;
        }
        let mut left = version(self.first, key, a);
        let mut right = version(self.other, key, b);
        if key == "removed" {
            legacy_restore(self.first, self.other, &mut left, &right);
            legacy_restore(self.other, self.first, &mut right, &left);
        }
        let take =
            if left.3.is_empty() != right.3.is_empty() && (left.2 == right.2 || left.3 == right.2 || right.3 == left.2) {
                !right.3.is_empty()
            } else {
                right > left
            };
        let (won, lost, old) = if take { (&right, &left, a) } else { (&left, &right, b) };
        let (winner, loser) = if take {
            (self.other, self.first)
        } else {
            (self.first, self.other)
        };
        if !won.3.is_empty() || !lost.3.is_empty() {
            // An unstamped field of an old writer may win by its edit event. Keeping
            // the losing stamp would turn it into another edit on every merge.
            set(&mut self.result, key, won);
        }
        if won.2 != lost.2
            && won.3 != lost.2
            && (!key.starts_with("n:") || a[0]["text"] != b[0]["text"])
            // A real value on the original item is evidence too. It can predate
            // stamps or outlive the 50 events through which we knew its author.
            && (!lost.3.is_empty() || last_edit(loser, key).is_some() || !old.is_null())
            && (!won.3.is_empty() || last_edit(winner, key).is_some()
                || winner["created"] == loser["created"] && !words(key, if take { b } else { a }).is_null())
            && (matches!(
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
                    | "files"
                    | "relations"
                    | "source"
            ) || key.starts_with("n:"))
        {
            let (name, value) = if key.starts_with("n:") {
                ("comment", &old[0]["text"])
            } else {
                (key, old)
            };
            let text = match value {
                Value::Null => "(cleared)".to_owned(),
                Value::String(text) => text.clone(),
                value => value.to_string(),
            };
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
            let skip = events.len().saturating_sub(50);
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
        let skip = entries.len().saturating_sub(200);
        for entry in entries.into_iter().skip(skip) {
            let mut note = entry[0].clone();
            let number = entry[2].as_u64().filter(|n| used.insert(*n)).unwrap_or_else(|| {
                high = high.saturating_add(1);
                high
            });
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

pub(in crate::queue) fn join(a: &Row, b: &Row) -> Row {
    if a.item == b.item && b.made.is_empty() {
        return a.clone();
    }
    let rank = |row: &Row| (row.changed_at() as i64, clock(&row.item), check(&row.item));
    let (first, other) = if rank(a) >= rank(b) { (a, b) } else { (b, a) };
    let mut merge = Merge {
        first: &first.item,
        other: &other.item,
        result: first.item.clone(),
        conflicts: Default::default(),
    };
    let mut body = &first.item;
    for key in fields(&first.item, &other.item) {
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
    let owner = merge.result["owner"].as_str().unwrap_or(&first.owner).to_owned();
    let mut made = a.made.clone();
    made.extend(b.made.iter().cloned());
    made.sort();
    made.dedup();
    Row {
        owner,
        item: merge.result,
        made,
    }
}
