//! Writes waiting for the main while it's away (`run/work-queue/to-main/<id>.json`): each is sent
//! once the main is back, in the order they were made, and shows at once, marked as waiting for it.

pub(in crate::queue) mod pending;

use crate::queue::store::{self, Error, Item, Items, Store};
use kuvo_store::format::{Fields, ObjectFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io, path::PathBuf, sync::Arc};

const ENTRY: ObjectFormat = ObjectFormat::additive("Work Queue change waiting for the main");
/// The fields a waiting change shows before the main takes it.
const SHOWN: [&str; 5] = ["title", "body", "status", "priority", "labels"];

/// A change made here for the main.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Waiting {
    /// `wqm_…`, in the order made.
    pub id: String,
    pub at: i64,
    /// The app's request (`{"method","path","headers","body"}`) or an agent's tool call
    /// (`{"name","args","agent"}`).
    pub act: Value,
    /// The conversation that made it, told if the main refuses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The main it waits for, by name.
    pub main: String,
    /// What it shows until then.
    pub shown: Shown,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Shown {
    /// The item it changes (or makes, with `create`).
    pub item: String,
    #[serde(default)]
    pub create: bool,
    /// An agent's provisional item. The main gives it a different ID.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default)]
    pub fields: Fields,
    /// A tool operation to look for in a copy that arrives before the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// The sending computer for an app edit. Its act ID comes from the waiting ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    /// A note it adds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Deleted (true) or brought back (false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<bool>,
    /// Who made it, as the item's history names them.
    #[serde(default)]
    pub by: Value,
}

pub fn act_id(waiting: &str) -> String {
    format!("wqa_{}", waiting.trim_start_matches("wqm_"))
}

/// A waiting write has no time limit. Every resend carries a fresh mail
/// timestamp, but keeps its original, time-ordered act ID. Keep the greatest
/// eight IDs per sender and item, plus the greatest ID retired. This last
/// one fences every discarded ID even after a restart or change of main.
pub(in crate::queue) const RECENT: usize = 8;

#[derive(Clone)]
pub(in crate::queue) struct RouteWrite {
    pub(in crate::queue) sender: String,
    pub(in crate::queue) id: String,
}

impl RouteWrite {
    pub fn new(sender: &str, id: &str) -> Self {
        Self { sender: sender.to_owned(), id: id.to_owned() }
    }

    fn receipts<'a>(&self, item: &'a Item) -> &'a [Value] {
        store::array(item.saved.get("routeWrites").and_then(|writes| writes.get(&self.sender)))
    }

    pub fn accepted(&self, item: &Item) -> bool {
        self.receipts(item).iter().any(|id| id.as_str() == Some(self.id.as_str()))
    }

    pub fn too_old(&self, item: &Item) -> bool {
        self.receipts(item).get(RECENT).and_then(Value::as_str).is_some_and(|floor| self.id.as_str() < floor)
    }
}

fn folder(store: &Store) -> PathBuf {
    store.root.join("to-main")
}

pub fn new_id(at: i64) -> io::Result<String> {
    let mut random = [0u8; 9];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    Ok(format!("wqm_{at:015}_{}", kuvo_wire::keys::encode(&random)))
}

fn valid(id: &str) -> bool {
    id.strip_prefix("wqm_").is_some_and(|tail| {
        (16..=60).contains(&tail.len())
            && tail.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

pub fn stage(store: &Store, entry: &Waiting) -> Result<(), Error> {
    let fields: Fields = serde_json::from_value(json!(entry)).map_err(io::Error::other)?;
    store::write(&folder(store).join(format!("{}.json", entry.id)), ENTRY, fields)?;
    Ok(())
}

/// Every waiting change, oldest first.
pub fn entries(store: &Store) -> Result<Vec<Waiting>, Error> {
    let mut all = Vec::new();
    for path in store::queue_files_checked(&folder(store))? {
        let Some(id) = path.file_stem().and_then(|name| name.to_str()).filter(|id| valid(id)) else {
            continue;
        };
        let Some(bytes) = kuvo_store::files::read(&path)? else {
            continue;
        };
        let value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        let record = ENTRY.decode(value)?;
        let entry: Waiting =
            serde_json::from_value(Value::Object(record.fields)).map_err(io::Error::other)?;
        if entry.id != id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Waiting Work Queue change has the wrong ID",
            ).into());
        }
        all.push(entry);
    }
    all.sort_by(|left, right| (left.at, &left.id).cmp(&(right.at, &right.id)));
    Ok(all)
}

/// Keep the original record, including fields this version may not know.
/// Refused changes are local recovery copies, never replayed or replicated.
pub fn keep_refused(store: &Store, id: &str) -> Result<(), Error> {
    let name = format!("{id}.json");
    let bytes = std::fs::read(folder(store).join(&name))?;
    kuvo_store::files::write_atomic_through(&store.root.join("refused").join(name), &bytes, &store.root)?;
    Ok(())
}

pub fn remove(store: &Store, id: &str) -> Result<(), Error> {
    if !valid(id) {
        return Ok(());
    }
    kuvo_store::files::remove_file_synced(&folder(store).join(format!("{id}.json")))?;
    store::wrote_state(&store.root);
    Ok(())
}

/// The waiting changes shown on the items they change, and the items they make, each marked as
/// waiting for the main (`waitingFor`).
pub fn overlay(store: &Store, items: &mut Items) -> Result<(), Error> {
    let mut pending = std::collections::HashSet::new();
    let mut accepted_ids = std::collections::HashMap::<String, String>::new();
    for entry in entries(store)? {
        let shown = &entry.shown;
        let mut index = items.iter().position(|item| item.id == shown.item);
        if index.is_none() && !shown.create {
            let id = match accepted_ids.get(&shown.item) {
                Some(id) => Some(id.clone()),
                None => match pending::outcome(store, &shown.item)? {
                    Some(pending::Outcome::Created(id)) => Some(id),
                    _ => None,
                },
            };
            index = id.and_then(|id| items.iter().position(|item| item.id == id));
        }
        // A copy can beat the acknowledgement. Never add a provisional note or
        // item again, or cover a newer edit with an already accepted change.
        if entry.act.get("name").is_some() {
            // The main gives a new item its final ID, so find it by operation.
            if let Some(op) = entry.act["operation"].as_str().or(shown.operation.as_deref()) {
                let accepted = |item: &Item| item.saved.get("toolReplies").is_some_and(|replies| replies.get(op).is_some());
                let applied = if shown.create {
                    if let Some(item) = items.iter().find(|item| accepted(item)) {
                        accepted_ids.insert(shown.item.clone(), item.id.clone());
                        true
                    } else {
                        false
                    }
                } else {
                    index.is_some_and(|i| accepted(&items[i]))
                };
                if applied || !pending.insert(op.to_owned()) {
                    continue;
                }
            }
        } else if let Some(index) = index {
            let saved = &items[index].saved;
            if shown.create && saved.contains_key("creationReceipt")
                || shown.sender.as_ref().is_some_and(|sender| {
                    let write = RouteWrite::new(sender, &act_id(&entry.id));
                    write.accepted(&items[index]) || write.too_old(&items[index])
                })
            {
                continue;
            }
        }
        let stamp = json!({"at":entry.at,"by":shown.by.clone()});
        let (mut row, owner, on_main) = match index {
            Some(index) => (
                Value::Object((*items[index].saved).clone()),
                items[index].owner.clone(),
                items[index].on_main,
            ),
            None if shown.create => {
                let owner = shown.owner.clone().filter(|owner| store::owner_id(owner)).unwrap_or_else(|| "usr_you".into());
                let row = json!({"id":shown.item,"owner":owner,"title":"","body":"","status":"todo",
                    "order":0,"labels":[],"notes":[],"files":[],"links":[],"sessions":[],
                    "created":stamp,"updated":stamp});
                (row, owner, true)
            }
            None => continue,
        };
        for name in SHOWN {
            if let Some(value) = shown.fields.get(name).filter(|value| !value.is_null()) {
                row[name] = value.clone();
            }
        }
        if let Some(note) = &shown.note {
            let mut notes = store::array(row.get("notes")).to_vec();
            notes.push(json!({"at":entry.at,"by":shown.by.clone(),"text":note}));
            row["notes"] = notes.into();
        }
        match shown.removed {
            Some(true) => row["removed"] = stamp.clone(),
            Some(false) => {
                row.as_object_mut().expect("an item").remove("removed");
            }
            None => {}
        }
        row["updated"] = stamp;
        row["waitingFor"] = entry.main.clone().into();
        if shown.fixed {
            row["waitingFixed"] = true.into();
        }
        let Some(mut item) = Item::read(&owner, &row) else {
            continue;
        };
        item.on_main = on_main;
        item.waiting = true;
        let (items, item) = (Arc::make_mut(items), Arc::new(item));
        match index {
            Some(index) => items[index] = item,
            None => items.push(item),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_arriving_before_the_answer_only_shows_each_note_once() {
        use crate::queue::copies::files::{self, Row};

        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let id = "wqi_AAAAAAAAAAAAAAAAAAAA";
        let by = json!({"session":"ses_agent","name":"Agent"});
        for (at, operation) in [(1, "first"), (2, "second")] {
            stage(&store, &Waiting {
                id: new_id(at).unwrap(), at, main: "Studio".into(), session: Some("ses_agent".into()),
                act: json!({"name":"queue_update","operation":operation,"args":{"item":id,"note":"Same"}}),
                shown: Shown { item: id.into(), by: by.clone(), note: Some("Same".into()), ..Shown::default() },
            }).unwrap();
        }
        // Identical notes from separate calls both count. Only the first is in the copy.
        let mut item = json!({"id":id,"status":"todo","title":"Task",
            "notes":[{"at":3,"by":by,"text":"Same","id":"one"}],"toolReplies":{"first":{}}});
        let copy = |item| files::apply(&store, vec![Row { owner: "usr_you".into(), item }], &[]).unwrap();
        copy(item.clone());
        let shown = store.items().unwrap();
        assert_eq!(shown[0].notes.len(), 2);
        assert_eq!(shown[0].notes[0]["id"], "one");
        assert!(shown[0].waiting);

        item["notes"].as_array_mut().unwrap().push(json!({"at":4,"by":by,"text":"Same","id":"two"}));
        item["toolReplies"]["second"] = json!({});
        copy(item);
        let shown = store.items().unwrap();
        assert_eq!(shown[0].notes.iter().map(|note| note["id"].as_str().unwrap()).collect::<Vec<_>>(), ["one", "two"]);
        assert!(!shown[0].waiting);
        assert_eq!(entries(&store).unwrap().len(), 2);
    }

    #[test]
    fn a_waiting_change_shows_on_its_item_and_a_waiting_item_shows_without_a_number() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let stamp = json!({"at":1,"by":{"user":true}});
        let id = format!("wqi_{}", "a".repeat(20));
        let kept = json!({"id":id,"title":"Kept","status":"todo","number":7,"created":stamp,"updated":stamp});
        let mut items = Arc::new(vec![Arc::new(Item::read("usr_you", &kept).unwrap())]);
        let by = json!({"session":"ses_agent","name":"Agent"});
        let fields: Fields = serde_json::from_value(json!({"status":"done"})).unwrap();
        stage(&store, &Waiting { id: new_id(5).unwrap(), at: 5, act: json!({}), session: Some("ses_agent".into()),
            main: "Studio".into(), shown: Shown { item: id.clone(), fields, note: Some("Shipped".into()), by: by.clone(), ..Shown::default() } }).unwrap();
        let fields: Fields = serde_json::from_value(json!({"title":"New one"})).unwrap();
        let made = format!("wqi_{}", "b".repeat(20));
        stage(&store, &Waiting { id: new_id(6).unwrap(), at: 6, act: json!({}), session: None, main: "Studio".into(),
            shown: Shown { item: made.clone(), create: true, fields, by, ..Shown::default() } }).unwrap();
        overlay(&store, &mut items).unwrap();
        assert_eq!((items[0].status.as_str(), items[0].number, items[0].waiting), ("done", Some(7.0), true));
        assert_eq!(items[0].notes.last().unwrap()["text"], "Shipped");
        assert_eq!(items[0].saved["waitingFor"], "Studio");
        assert_eq!((items[1].id.as_str(), items[1].title.as_str(), items[1].number), (made.as_str(), "New one", None));
        remove(&store, &entries(&store).unwrap()[0].id).unwrap();
        assert_eq!(entries(&store).unwrap().len(), 1);
    }
}
