//! One counted change of the main's queue as it goes to the other computers: what changed in each
//! item (`patch`), and a check of what the queue is after it. The check is made of the one before it
//! and of the items as they are now, so a computer that comes to the same check has the same queue,
//! and one that missed a change can't.
//!
//! The main saves each with the change it's of (`saved`), and so does a computer that takes it in:
//! whichever is the main later knows what another one lacks (`Tables::steps_since`).
//!
//! A change of an item with an offline client's history says all of what the item says now: its
//! newest version there. That isn't saved again with each change (`Diff::kept`): it has instead what
//! the version before it said differently, and is put together from the item as it is now, the last
//! change first (`told`).

use super::files::Row;
use crate::queue::items::offline::next_versions;
use crate::queue::store::{Error, Item, Items};
use kuvo_peers::copies::patch;
use kuvo_store::format::Fields;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    sync::Arc,
};

/// A term, and the count of changes in it.
pub type Position = (u64, u64);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Diff {
    /// Where the count is with it, only where that isn't one after the change before it: a computer
    /// took the queue over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Position>,
    /// Each item it changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Part>,
    pub check: String,
    // A computer on beta 104 is sent the whole patch. This optional index says
    // which parts newer readers can reproduce from the changed fields.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) derive: BTreeMap<usize, Derived>,
    /// What the newest versions of the items it changed were before it. Only kept here, never sent.
    #[serde(skip)]
    pub was: BTreeMap<String, Before>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Derived(Option<(i64, String)>, bool);

impl Derived {
    /// Only omit a value after reproducing it exactly. A merge, an edit
    /// with a custom layout or a write by an older release can differ.
    fn of(was: &Value, now: &Value) -> Option<Self> {
        let clock = now["revisions"].as_object().and_then(|map| {
            let (at, writer) = map.iter().filter(|(key, v)| was["revisions"][*key] != **v)
                .filter_map(|(_, v)| Some((v[0].as_i64()?, v[1].as_str()?))).max()?;
            let mut copy = now.clone();
            copy["revisions"] = was["revisions"].clone();
            super::reconcile::record(was, &mut copy, writer, at);
            (copy["revisions"] == now["revisions"]).then(|| (at, writer.to_owned()))
        });
        let versions = &now["offlineEdits"]["versions"];
        let observe = versions != &was["offlineEdits"]["versions"]
            && next_versions(was, now).as_ref() == Some(versions);
        (clock.is_some() || observe).then_some(Self(clock, observe))
    }

    fn shorten(&self, change: &mut Value) {
        let Some(fields) = change.as_object_mut() else { return };
        if self.0.is_some() {
            fields.remove("revisions");
        }
        if self.1 && let Some(edits) = fields.get_mut("offlineEdits") {
            // The very first observation inserts an object with ["=", value].
            // Keep its other fields even when they are empty. Later observations
            // patch the existing object and need only the changed fields.
            if edits[0] == "=" {
                if let Some(initial) = edits[1].as_object_mut() { initial.remove("versions"); }
            } else if let Some(delta) = edits.as_object_mut() {
                delta.remove("versions");
                if delta.is_empty() { fields.remove("offlineEdits"); }
            }
        }
        *change = json!(["r",change,self.0,self.1]);
    }
}

/// Select the representation before measuring a delivery. Old peers see
/// exactly the original step, including the full patches of derived fields.
pub(super) fn for_peer(mut steps: Vec<Value>, compact: bool) -> Vec<Value> {
    for step in &mut steps {
        let Some(index) = step.as_object_mut().and_then(|obj| obj.remove("derive")) else { continue };
        if compact && let Ok(parts) = serde_json::from_value::<BTreeMap<usize, Derived>>(index) {
            for (n, derived) in parts {
                if let Some(patch) = step["items"].get_mut(n).and_then(|part| part.get_mut(1)) {
                    derived.shorten(patch);
                }
            }
        }
    }
    steps
}

pub(super) fn shorten(was: &Value, now: &Value, patch: &mut Value) {
    if let Some(derived) = Derived::of(was, now) {
        derived.shorten(patch);
    }
}

pub(super) fn expand(was: &Value, change: &Value) -> Option<Value> {
    if change[0] != "r" { return patch::apply(Some(was), change); }
    if !change[1].is_object() { return None; }
    let mut now = patch::apply(Some(was), &change[1])?;
    if !now.is_object() { return None; }
    if change[3].as_bool()? {
        let versions = next_versions(was, &now)?;
        now.get_mut("offlineEdits")?.as_object_mut()?.insert("versions".into(), versions);
    }
    if !change[2].is_null() {
        if !now["revisions"].is_null() && !now["revisions"].is_object() { return None; }
        super::reconcile::record(was, &mut now, change[2][1].as_str()?, change[2][0].as_i64()?);
    }
    Some(now)
}

/// An item's newest version (`offlineEdits`) before a change, by the one after it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Before {
    /// Which it was and which it became, by their revisions. Null: it had none.
    from: Value,
    to: Value,
    /// Each field it says differently: what it was, or nothing where it wasn't there.
    /// (Of an item that's gone, only where a change kept before this one needs them: `forget`.)
    fields: BTreeMap<String, Vec<Value>>,
    /// Whether the change says the version it became.
    said: bool,
}

fn newest(item: &Value) -> Option<&Value> {
    item["offlineEdits"]["versions"].as_array()?.last().filter(|version| version["fields"].is_object())
}

/// The last version a change of an item (`patch`) says.
fn said(change: &mut Value) -> Option<&mut Value> {
    fn whole(patch: &mut Value) -> &mut Value {
        if patch[0] == "=" { &mut patch[1] } else { patch }
    }
    let versions = whole(whole(change).get_mut("offlineEdits")?).get_mut("versions")?;
    let versions = if versions[0] == "+" { versions.get_mut(4)? } else { whole(versions) };
    versions.as_array_mut()?.last_mut().filter(|version| version["fields"].is_object())
}

impl Before {
    fn of(was: Option<&Value>, now: Option<&Value>, change: &mut Value) -> Option<Self> {
        let (was, now) = (was.and_then(newest), now.and_then(newest));
        if was == now { return None; }
        let fields = |version: Option<&Value>| version.and_then(|version| version["fields"].as_object().cloned()).unwrap_or_default();
        let revision = |version: Option<&Value>| version.map(|version| version["revision"].clone()).unwrap_or_default();
        let (before, after) = (fields(was), fields(now));
        let changed = before.iter().filter(|(name, value)| after.get(*name) != Some(*value)).map(|(name, value)| (name.clone(), vec![value.clone()]));
        let new = after.keys().filter(|name| !before.contains_key(*name)).map(|name| (name.clone(), Vec::new()));
        Some(Self {
            from: revision(was), to: revision(now),
            // (Nothing is to be put together from before its first.)
            fields: if was.is_some() { changed.chain(new).collect() } else { BTreeMap::new() },
            said: now.is_some() && said(change).as_deref() == now,
        })
    }
}

impl Diff {
    /// The items that are gone with it, with what they said.
    pub fn gone(&self) -> impl Iterator<Item = &str> {
        self.was.iter().filter(|(_, was)| was.to.is_null() && !was.fields.is_empty()).map(|(id, _)| id.as_str())
    }

    /// Lets go of what an item that's gone said.
    pub fn forget(&mut self, id: &str) {
        if let Some(was) = self.was.get_mut(id) { was.fields.clear(); }
    }

    /// As it's saved.
    pub fn kept(&self) -> Result<Value, Error> {
        let mut kept = serde_json::to_value(self).map_err(io::Error::other)?;
        if self.was.is_empty() { return Ok(kept); }
        for part in kept["items"].as_array_mut().into_iter().flatten() {
            if part[0].as_str().and_then(|id| self.was.get(id)).is_some_and(|was| was.said)
                && let Some(version) = said(&mut part[1])
            {
                version["fields"] = json!({});
            }
        }
        kept["was"] = serde_json::to_value(&self.was).map_err(io::Error::other)?;
        Ok(kept)
    }
}

/// The most that changes say once they're put together, in characters: as much as is kept of them.
const MOST: usize = 4_000_000;

/// Changes as they were made, from how they're saved: `now` has the items as they are after the last
/// of them. None: they lead somewhere else, or are too much.
pub fn told(mut steps: Vec<Value>, now: &[&Items]) -> Result<Option<Vec<Value>>, Error> {
    let mut versions = HashMap::<String, (Value, Fields)>::new();
    let mut length = 0;
    for step in steps.iter_mut().rev() {
        let Some(was) = step.as_object_mut().and_then(|step| step.shift_remove("was")) else { continue };
        let was: BTreeMap<String, Before> = serde_json::from_value(was).map_err(io::Error::other)?;
        for (id, was) in was {
            let version = versions.remove(&id).or_else(|| now.iter().find_map(|items| {
                let item = items.iter().find(|item| item.id == id)?;
                let version = item.saved.get("offlineEdits")?["versions"].as_array()?.last()?;
                (version["revision"] == was.to).then(|| Some((was.to.clone(), version["fields"].as_object()?.clone())))?
            }));
            let (revision, mut fields) = version.unwrap_or_default();
            if revision != was.to { return Ok(None); }
            if was.said {
                let part = step["items"].as_array_mut().into_iter().flatten().find(|part| part[0] == *id);
                let Some(version) = part.and_then(|part| said(&mut part[1])) else { return Ok(None) };
                version["fields"] = fields.clone().into();
                length += version.to_string().chars().count();
                if length > MOST { return Ok(None); }
            }
            for (name, mut value) in was.fields {
                match value.pop() {
                    Some(value) => _ = fields.insert(name, value),
                    None => _ = fields.shift_remove(&name),
                }
            }
            // (Before it had a version it said nothing: one that went may have come back with other texts.)
            if was.from.is_null() { fields.clear(); }
            versions.insert(id, (was.from, fields));
        }
    }
    Ok(Some(steps))
}

/// What changed in an item: its ID; the patch of its fields, or null where it's gone; and the IDs of
/// what other computers asked for in it (`Made`), as whichever is the main by then never makes one
/// of them again. (Those are new with this change: they're said once.)
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: String,
    pub patch: Value,
    pub made: Vec<String>,
}

impl Serialize for Part {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq([json!(self.id), self.patch.clone()].into_iter().chain(self.made.iter().map(|id| json!(id))))
    }
}

impl<'de> Deserialize<'de> for Part {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let mut said = Vec::<Value>::deserialize(from)?.into_iter();
        let mut text = |what| match said.next() {
            Some(Value::String(text)) => Ok(Some(text)),
            None => Ok(None),
            Some(_) => Err(serde::de::Error::custom(what)),
        };
        let id = text("an item's ID")?.ok_or_else(|| serde::de::Error::custom("an item's ID"))?;
        let patch = said.next().ok_or_else(|| serde::de::Error::custom("what changed in an item"))?;
        let made = said.map(|id| id.as_str().map(str::to_owned).ok_or_else(|| serde::de::Error::custom("a change's ID"))).collect::<Result<_, _>>()?;
        Ok(Self { id, patch, made })
    }
}

/// An item's fields as they're compared: with whose queue it's in.
pub(in crate::queue) fn document(owner: &str, mut fields: Fields) -> Value {
    fields.insert("owner".into(), owner.into());
    fields.into()
}

/// This slot accepts a string on beta 104. Receipts on that release are
/// keyed by the string alone, so simultaneous removals must have distinct keys.
pub(in crate::queue) fn deletion(id: &str, at: i64) -> String {
    format!("!{at}.{}", kuvo_wire::keys::encode(&kuvo_wire::json::digest(&json!(id))[..8]))
}

pub(in crate::queue) fn deleted_at(id: &str, marker: &str) -> Option<i64> {
    let at = marker.strip_prefix('!')?.split_once('.')?.0.parse().ok()?;
    (deletion(id, at) == marker).then_some(at)
}

/// Eight bytes: enough to tell the queue's few thousand kept states apart, and not a secret.
fn short(hash: Sha256) -> String {
    kuvo_wire::keys::encode(&hash.finalize()[..8])
}

/// What a queue that wasn't counted by its changes yet is checked by: all of it.
pub fn check_of(items: &Items, at: Position) -> String {
    let mut hash = Sha256::new();
    hash.update(json!(at).to_string());
    let mut items: Vec<_> = items.iter().collect();
    items.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    for item in items {
        hash.update(item.digest());
    }
    short(hash)
}

/// The check after a change of these items (none: it's gone), from the one before it.
fn next_check<'a>(before: &str, at: Position, items: impl Iterator<Item = (&'a Part, Option<[u8; 32]>)>) -> String {
    let mut hash = Sha256::new();
    hash.update(before);
    hash.update(json!(at).to_string());
    for (part, digest) in items {
        hash.update(json!([part.id, part.made]).to_string());
        hash.update(digest.unwrap_or_default());
    }
    short(hash)
}

/// The change that made `now` of `was`, which was at `from` with the check `before`; `made`: what
/// others asked for in it, by item. None: nothing changed, and it's
/// still the same count.
pub fn between(was: &Items, now: &Items, made: &BTreeMap<String, Vec<String>>, before: &str, from: Position, at: Position) -> Option<Diff> {
    // (An item that wasn't changed is the very same one.)
    let changed = |all: &Items, other: &Items| -> BTreeMap<String, Arc<Item>> {
        let others: HashMap<&str, &Arc<Item>> = other.iter().map(|item| (item.id.as_str(), item)).collect();
        all.iter().filter(|item| !others.get(item.id.as_str()).is_some_and(|other| {
            Arc::ptr_eq(other, item) || (other.owner == item.owner && other.saved == item.saved)
        })).map(|item| (item.id.clone(), item.clone())).collect()
    };
    let (was, now) = (changed(was, now), changed(now, was));
    let ids: BTreeSet<&String> = was.keys().chain(now.keys()).chain(made.keys()).collect();
    let next = (from.0, from.1 + 1);
    let (mut parts, mut before_it, mut derive) = (Vec::new(), BTreeMap::new(), BTreeMap::new());
    for id in ids {
        let made = made.get(id).cloned().unwrap_or_default();
        let item = now.get(id);
        let of = |item: Option<&Arc<Item>>| item.map(|item| document(&item.owner, item.saved.whole()));
        let (was, now) = (of(was.get(id)), of(item));
        let mut patch = match (&was, &now) {
            (Some(was), Some(now)) => {
                if let Some(how) = Derived::of(was, now) { derive.insert(parts.len(), how); }
                patch::between(was, now)
            }
            (None, Some(now)) => Some(patch::whole(now)),
            (Some(_), None) => Some(Value::Null),
            (None, None) => None,
        };
        if let Some(before) = patch.as_mut().and_then(|patch| Before::of(was.as_ref(), now.as_ref(), patch)) { before_it.insert(id.clone(), before); }
        if patch.is_none() && made.is_empty() {
            continue;
        }
        // (Asked for in an item that didn't change by it: nothing of it is said or checked.)
        let digest = item.filter(|_| patch.is_some()).map(|item| item.digest());
        parts.push((Part { id: id.clone(), patch: patch.unwrap_or_else(|| json!({})), made }, digest));
    }
    if parts.is_empty() && at == next {
        return None;
    }
    let check = next_check(before, at, parts.iter().map(|(part, digest)| (part, *digest)));
    Some(Diff { at: (at != next).then_some(at), items: parts.into_iter().map(|(part, _)| part).collect(), check, derive, was: before_it })
}

/// A queue being brought on by the main's changes, all of them or none.
pub struct Applying {
    items: Items,
    changed: BTreeMap<String, Option<Row>>,
    pub at: Position,
    pub check: String,
    /// Of the last change it took in (`Diff::was`).
    pub was: BTreeMap<String, Before>,
}

/// What the changes leave of the items they changed.
pub struct Applied {
    pub rows: Vec<Row>,
    pub gone: Vec<String>,
    /// What others asked for, each with its item.
    pub made: Vec<(String, String)>,
}

impl Applying {
    pub fn new(items: &Items, at: Position, check: String) -> Self {
        Self { items: items.clone(), changed: BTreeMap::new(), at, check, was: BTreeMap::new() }
    }

    /// Takes in a change. False: it's not one of this queue as it is here.
    pub fn take(&mut self, diff: &Diff) -> bool {
        self.take_and_keep(&mut diff.clone())
    }

    pub(super) fn take_and_keep(&mut self, diff: &mut Diff) -> bool {
        let at = diff.at.unwrap_or((self.at.0, self.at.1 + 1));
        // (Each item once, in order, as the main says them: what a change makes is never more than what
        // was here and the change together.)
        if !diff.items.is_sorted_by(|one, next| one.id < next.id) { return false; }
        self.was.clear();
        let mut digests = Vec::new();
        for (n, part) in diff.items.iter_mut().enumerate() {
            let was = match self.changed.get(&part.id) {
                Some(changed) => changed.as_ref().map(|row| row.item.clone()),
                None => self.items.iter().find(|item| item.id == part.id).map(|item| document(&item.owner, item.saved.whole())),
            };
            let mut before = |now: Option<&Value>, patch: &Value| if let Some(before) = Before::of(was.as_ref(), now, &mut patch.clone()) { self.was.insert(part.id.clone(), before); };
            if part.patch.is_null() {
                before(None, &part.patch);
                self.changed.insert(part.id.clone(), None);
                digests.push(None);
                continue;
            }
            if part.patch.as_object().is_some_and(serde_json::Map::is_empty) {
                digests.push(None);
                continue;
            }
            let item = if part.patch[0] == "r" {
                let Some(was) = was.as_ref() else { return false };
                let Some(item) = expand(was, &part.patch) else { return false };
                // Keep the ordinary patch so this member can take over and
                // answer a beta 104 computer.
                let Some(full) = patch::between(was, &item) else { return false };
                part.patch = full;
                if let Some(how) = Derived::of(was, &item) { diff.derive.insert(n, how); }
                item
            } else {
                let Some(item) = patch::apply(was.as_ref(), &part.patch) else { return false };
                item
            };
            let Some(owner) = item["owner"].as_str().map(str::to_owned) else { return false };
            digests.push(Some(kuvo_wire::json::digest(&item)));
            before(Some(&item), &part.patch);
            self.changed.insert(part.id.clone(), Some(Row::new(owner, item)));
        }
        if next_check(&self.check, at, diff.items.iter().zip(digests)) != diff.check {
            return false;
        }
        (self.at, self.check) = (at, diff.check.clone());
        true
    }

    pub fn done(self, diffs: &[Diff]) -> Result<Applied, Error> {
        let made = diffs.iter().flat_map(|diff| &diff.items).flat_map(|part| part.made.iter().map(|id| (id.clone(), part.id.clone()))).collect();
        let (mut rows, mut gone) = (Vec::new(), Vec::new());
        for (id, changed) in self.changed {
            match changed {
                Some(row) if row.id() == Some(id.as_str()) => rows.push(row),
                Some(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "A Work Queue change names another item").into()),
                None => gone.push(id),
            }
        }
        Ok(Applied { rows, gone, made })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(all: &[Value]) -> Items {
        let mut items: Vec<_> = all.iter().map(|item| Arc::new(Item::read(item["owner"].as_str().unwrap(), item).unwrap())).collect();
        items.sort_by(|a, b| (&a.owner, &a.id).cmp(&(&b.owner, &b.id)));
        Arc::new(items)
    }

    fn item(letter: &str, history: usize) -> Value {
        let stamp = json!({"at":1,"by":{"user":true}});
        json!({"id":format!("wqi_{}", letter.repeat(20)),"owner":"usr_you","title":letter,"status":"todo","created":stamp,"updated":stamp,
            "body":"Some words. ".repeat(history), "notes":vec![json!({"at":1,"text":"A note."}); history]})
    }

    fn asked(id: &str, made: &str) -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([(id.to_owned(), vec![made.to_owned()])])
    }

    /// `now`, once it's proven that a computer with `was` gets there by the change.
    fn change(was: &[Value], now: &[Value], made: &BTreeMap<String, Vec<String>>) -> Diff {
        let (was, now) = (items(was), items(now));
        let before = check_of(&was, (3, 7));
        let diff = between(&was, &now, made, &before, (3, 7), (3, 8)).unwrap();
        let sent: Diff = serde_json::from_str(&serde_json::to_string(&diff).unwrap()).unwrap();
        assert_eq!(sent, Diff { was: BTreeMap::new(), ..diff.clone() });
        let mut copy = Applying::new(&was, (3, 7), before.clone());
        assert!(copy.take(&sent));
        assert_eq!((copy.at, copy.check.as_str()), ((3, 8), diff.check.as_str()));
        let Applied { rows, gone, made: receipts } = copy.done(&[sent]).unwrap();
        let mut all: BTreeMap<_, _> = was.iter().map(|item| (item.id.clone(), document(&item.owner, item.saved.whole()))).collect();
        gone.iter().for_each(|id| { all.remove(id).unwrap(); });
        rows.into_iter().for_each(|row| { all.insert(row.id().unwrap().into(), row.item); });
        assert_eq!(all.into_values().collect::<Vec<_>>(), now.iter().map(|item| document(&item.owner, item.saved.whole())).collect::<Vec<_>>());
        assert_eq!(receipts, made.iter().flat_map(|(item, ids)| ids.iter().map(|id| (id.clone(), item.clone()))).collect::<Vec<_>>());
        diff
    }


    #[test]
    fn starting_offline_history_sends_no_existing_text_and_replays_on_beta() {
        let mut was = item("a", 400);
        was["notes"] = json!([{"id":"old","number":1,"text":"Keep these words","at":1,"by":{"user":true}}]);
        was["noteSequence"] = json!(1);
        let mut now = was.clone();
        let mut seed = was.clone();
        seed["offlineEdits"] = json!({"versions":[],"choices":[],"receipts":[],"additions":{}});
        now["offlineEdits"] = seed["offlineEdits"].clone();
        now["offlineEdits"]["versions"] = next_versions(&seed, &now).unwrap();
        let diff = change(&[was.clone()], &[now], &Default::default());
        let sent = for_peer(vec![json!(diff)], true);
        let wire = sent[0].to_string();
        assert!(!wire.contains("Some words") && !wire.contains("Keep these words"), "{} bytes", wire.len());
        let held = items(&[was]);
        let mut copy = Applying::new(&held, (3, 7), check_of(&held, (3, 7)));
        let mut received: Diff = serde_json::from_str(&wire).unwrap();
        assert!(copy.take_and_keep(&mut received));
        assert_eq!(for_peer(vec![json!(received)], false)[0]["items"], json!(diff.items));
        eprintln!("First snapshot {} -> {} bytes", for_peer(vec![json!(diff)], false)[0].to_string().len(), wire.len());
    }

    #[test]
    fn a_checked_status_step_sends_one_clock_and_no_snapshot_text() {
        let mut was = item("a", 0);
        was["body"] = "Keep this long unchanged paragraph here. ".repeat(200).into();
        was["notes"] = json!([{"id":"n","number":1,"at":1,"by":{"user":true},"text":"Previous comment"}]);
        let fields = json!({"title":"a","body":was["body"],"status":"todo","priority":null,"labels":null,
            "assignee":null,"due":null,"order":{"status":"todo","position":null},"note:n":"Previous comment"});
        was["offlineEdits"] = json!({"versions":[{"revision":"x","fields":fields,"deleted":false}],"receipts":[],"additions":{},"choices":[]});
        let mut now = was.clone();
        now["status"] = "done".into();
        now["order"] = json!(12);
        now["doneAt"] = json!(22);
        let mut fields = fields;
        fields["order"] = json!({"status":"done","position":12});
        fields["status"] = "done".into();
        let revision = kuvo_wire::keys::encode(&kuvo_wire::json::digest(&json!([was["id"], "x", false, fields])));
        now["offlineEdits"]["versions"].as_array_mut().unwrap().push(json!({"revision":revision,"fields":fields,"deleted":false}));
        super::super::reconcile::record(&was, &mut now, "one-clock", 22);
        let diff = change(&[was.clone()], &[now], &Default::default());
        let sent = for_peer(vec![json!(diff)], true);
        let wire = sent[0].to_string();
        assert!(!wire.contains("unchanged paragraph") && !wire.contains("Previous comment"), "{} bytes", wire.len());
        assert_eq!(wire.matches("one-clock").count(), 1);
        let was = items(&[was]);
        let mut copy = Applying::new(&was, (3, 7), check_of(&was, (3, 7)));
        let mut received: Diff = serde_json::from_str(&wire).unwrap();
        assert!(copy.take_and_keep(&mut received));
        received.was = std::mem::take(&mut copy.was);
        assert_eq!(received, diff, "a new main can serve the same change");
        let old = for_peer(vec![json!(received)], false);
        assert!(old[0].get("derive").is_none());
        assert_eq!(old[0]["items"], json!(diff.items));
        eprintln!("Status including offline history: {} -> {} bytes", old[0].to_string().len(), wire.len());
    }
    #[test]
    fn keeping_a_persons_decision_costs_one_field_when_history_moves_on() {
        use crate::queue::items::session_links::retire;

        let mut was = vec![item("a", 3000)];
        was.extend((0..3000).map(|n| {
            let mut other = item("b", 1);
            other["id"] = format!("wqi_{n:020}").into();
            other
        }));
        let size = |leaving: Option<&Value>, kept: &[Value]| {
            let mut now = was.clone();
            now[0]["updated"]["at"] = 5.into();
            now[0]["priority"] = "high".into();
            if let Some(event) = leaving {
                retire(&mut now[0], event, kept);
            }
            super::super::reconcile::record(&was[0], &mut now[0], "12345678901", 1_800_000_000_000);
            let diff = change(&was, &now, &BTreeMap::new());
            [true, false].map(|compact| for_peer(vec![json!(diff)], compact)[0].to_string().len())
        };
        let before = size(None, &[]);
        let mut handoff = json!({"at":1_800_000_000_000i64,"by":{"user":true},"kind":"handed"});
        let later = json!({"at":1_800_000_000_001i64,"by":{"session":"ses_a"},"kind":"handed"});
        assert_eq!(size(Some(&handoff), &[later]), before, "a superseded handoff adds no bytes");
        let after = size(Some(&handoff), &[]);
        eprintln!("Remembering the author: {before:?} -> {after:?} bytes");
        assert_eq!(after[0] - before[0], 31);
        assert_eq!(after[1] - before[1], 106);
        handoff["by"] = json!({"session":"ses_a"});
        let agent = size(Some(&handoff), &[]);
        assert_eq!(agent[0] - before[0], 32);
        assert_eq!(agent[1] - before[1], 107);
    }

    #[test]
    fn a_change_takes_what_it_changes_whatever_the_item_and_the_queue_have() {
        let size = |history, others: usize| {
            let mut was = vec![item("a", history)];
            was.extend((0..others).map(|n| { let mut other = item("b", 1); other["id"] = format!("wqi_{n:020}").into(); other }));
            let mut now = was.clone();
            now[0]["status"] = "done".into();
            now[0]["updated"]["at"] = 5.into();
            now[0]["notes"].as_array_mut().unwrap().push(json!({"at":5,"text":"Done."}));
            serde_json::to_string(&change(&was, &now, &BTreeMap::new())).unwrap().len()
        };
        let small = size(1, 0);
        assert!(small < 160, "{small}");
        assert!(size(3_000, 0) <= small + 6, "longer only by the digits that say where");
        assert_eq!(size(1, 3_000), small);
    }

    #[test]
    fn items_come_go_and_change_queues_with_what_others_asked_for() {
        let (a, b) = (item("a", 1), item("b", 1));
        let id = |item: &Value| item["id"].as_str().unwrap().to_owned();
        let mut moved = a.clone();
        moved["owner"] = "ses_other".into();
        assert_eq!(change(&[a.clone()], &[moved], &BTreeMap::new()).items[0].patch, json!({"owner":"ses_other"}));
        assert_eq!(change(&[a.clone(), b.clone()], &[a.clone()], &BTreeMap::new()).items, [Part { id: id(&b), patch: Value::Null, made: Vec::new() }]);
        change(&[a.clone()], &[a.clone(), b.clone()], &asked(&id(&b), "once"));
        change(&[a.clone(), b.clone()], &[a.clone()], &asked(&id(&b), "gone"));
        let same = change(&[a.clone()], &[a.clone()], &asked(&id(&a), "nothing"));
        assert_eq!(same.items, [Part { id: id(&a), patch: json!({}), made: vec!["nothing".into()] }]);
        let was = items(&[a]);
        assert_eq!(between(&was, &was, &BTreeMap::new(), "x", (3, 7), (3, 8)), None);
        // A new main's count is said though nothing changed: it tells which of two copies goes further.
        assert_eq!(between(&was, &was, &BTreeMap::new(), "x", (3, 7), (4, 8)).unwrap().at, Some((4, 8)));
    }

    #[test]
    fn a_change_of_another_queue_is_never_taken_in() {
        let (a, b) = (item("a", 1), item("b", 1));
        let mut now = a.clone();
        now["title"] = "Sown".into();
        let diff = change(&[a.clone()], &[now.clone()], &BTreeMap::new());
        let taken = |queue: &[Value], at, diff: &Diff| {
            let queue = items(queue);
            let check = check_of(&queue, at);
            Applying::new(&queue, at, check).take(diff)
        };
        assert!(taken(&[a.clone()], (3, 7), &diff));
        assert!(!taken(&[a.clone(), b.clone()], (3, 7), &diff), "it has an item the main doesn't");
        assert!(!taken(&[b], (3, 7), &diff), "it lacks the item");
        assert!(!taken(&[a.clone()], (3, 6), &diff), "it's behind");
        assert!(!taken(&[now], (3, 7), &diff), "it's past it");
        let mut other = diff.clone();
        other.items[0].made.push("never asked".into());
        assert!(!taken(&[a], (3, 7), &other));
    }

    /// An item said twice in one change is no change of the main's, whatever its check says.
    #[test]
    fn a_change_that_names_an_item_twice_is_refused() {
        let queue = items(&[item("a", 1)]);
        let before = check_of(&queue, (3, 7));
        let id = queue[0].id.clone();
        let (mut parts, mut digests, mut now) = (Vec::new(), Vec::new(), document(&queue[0].owner, queue[0].saved.whole()));
        for title in ["Sow", "Reap"] {
            now["title"] = title.into();
            parts.push(Part { id: id.clone(), patch: json!({"title":title}), made: Vec::new() });
            digests.push(Some(kuvo_wire::json::digest(&now)));
        }
        let check = |many: usize| next_check(&before, (3, 8), parts.iter().zip(digests.iter().copied()).take(many));
        for (many, taken) in [(1, true), (2, false)] {
            let diff = Diff { items: parts[..many].to_vec(), check: check(many), ..Diff::default() };
            assert_eq!(Applying::new(&queue, (3, 7), before.clone()).take(&diff), taken);
        }
    }

    /// What an item says now goes with each change of one with an offline client's history, and is saved
    /// with none: a change is read as it was sent, here and where it was taken in.
    #[test]
    fn a_change_is_saved_without_what_the_item_says_and_read_with_it() {
        let versioned = |n: usize| {
            let mut now = item("a", 60);
            let mut fields = json!({"title":format!("Title {n}"),"body":now["body"]});
            for note in 0..60 { fields[format!("note:{note}")] = format!("A note of some words, {note}.").into(); }
            if n > 3 { fields.as_object_mut().unwrap().shift_remove("note:7"); }
            if n > 5 { fields["note:60"] = "One more.".into(); }
            now["title"] = fields["title"].clone();
            json!([now, {"revision":format!("r{n}"),"fields":fields,"deleted":false}])
        };
        // The oldest versions go, and what isn't an offline client's comes in between.
        let mut states: Vec<Vec<Value>> = vec![vec![item("a", 60), item("b", 1)]];
        let mut versions = Vec::new();
        for n in 0..12 {
            let mut row = versioned(n);
            versions.push(row[1].take());
            if versions.len() > 4 { versions.remove(0); }
            row[0]["offlineEdits"] = json!({"versions":versions,"choices":[],"receipts":[],"additions":{}});
            states.push(vec![row[0].clone(), item("b", 1)]);
            row[0]["due"] = n.into();
            states.push(vec![row[0].take(), item("b", 1)]);
        }
        let last = states.last().unwrap()[0].clone();
        // It goes, and comes back with a note it didn't have.
        let mut back = last.clone();
        let newest = back["offlineEdits"]["versions"].as_array_mut().unwrap().last_mut().unwrap();
        newest["fields"]["note:back"] = "Only since it's back.".into();
        states.extend([vec![item("b", 1)], vec![back.clone(), item("b", 1)]]);
        states.push(vec![back]);

        let (mut at, mut check) = ((3, 7), check_of(&items(&states[0]), (3, 7)));
        let mut copy = Applying::new(&items(&states[0]), at, check.clone());
        let (mut sent, mut kept) = (Vec::new(), Vec::new());
        for pair in states.windows(2) {
            let next = (at.0, at.1 + 1);
            let diff = between(&items(&pair[0]), &items(&pair[1]), &BTreeMap::new(), &check, at, next).unwrap();
            assert!(copy.take(&diff));
            assert_eq!(copy.was, diff.was);
            sent.push(serde_json::to_value(&diff).unwrap());
            kept.push(serde_json::to_value(diff.kept().unwrap()).unwrap());
            (at, check) = (next, diff.check);
        }
        let now = items(states.last().unwrap());
        for from in 0..=sent.len() {
            assert_eq!(told(kept[from..].to_vec(), &[&now]).unwrap().unwrap(), sent[from..], "{from}");
        }
        // One that's gone is kept without what it said, where the changes before it don't need that.
        let id = last["id"].as_str().unwrap();
        let gone = kept.iter().position(|step| step["items"] == json!([[id, null]])).unwrap();
        let needing = kept[..gone].iter().rposition(|step| step["was"][id]["said"] == true).unwrap();
        assert_ne!(kept[gone]["was"][id]["fields"], json!({}));
        kept[gone]["was"][id]["fields"] = json!({});
        for from in needing + 1..=sent.len() {
            assert_eq!(told(kept[from..].to_vec(), &[&now]).unwrap().unwrap(), sent[from..], "{from}");
        }
        let (long, short) = (sent[10].to_string().len(), kept[10].to_string().len());
        assert!(short < 700 && long > 5 * short, "{long} sent, {short} saved");
        // It's of another list than the one that's here: nothing is made up.
        assert_eq!(told(kept[..9].to_vec(), &[&now]).unwrap(), None);
        assert_eq!(told(kept.clone(), &[&items(&[])]).unwrap(), None);
    }

    /// A number is the same however it's written, and is never a hair off after its way there.
    #[test]
    fn numbers_keep_their_exact_value() {
        let mut was = item("a", 1);
        was["order"] = json!(0.1 + 0.2);
        let mut now = was.clone();
        now["order"] = json!(5e-324);
        now["due"] = json!(1_766_000_000_000.0);
        change(&[was.clone()], &[now], &BTreeMap::new());
    }
}
