//! Writes waiting for the main while it's away: each is sent
//! once the main is back, in the order they were made, and shows at once, marked as waiting for it.

pub(in crate::queue) mod pending;

use crate::queue::store::{self, Error, Item, Items, Store};
use kuvo_store::{files, format::{Fields, ObjectFormat}, work_queue::change::TO_MAIN};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io, sync::Arc};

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
    /// What the main makes a tool call under that named no operation of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// The main has made it, on this item: its change can come before its answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub made: Option<String>,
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

/// When the change an ID (`act_id`) names was made.
pub fn made_at(act: &str) -> Option<i64> {
    act.strip_prefix("wqa_")?.split_once('_')?.0.parse().ok()
}

/// What a change is kept as made under (`Made`): it goes to every computer, so it's short.
pub fn made_id(operation: &str) -> String {
    use sha2::{Digest, Sha256};
    kuvo_wire::keys::encode(&Sha256::digest(operation)[..8])
}

impl Waiting {
    /// What the main makes it under.
    pub fn operation(&self) -> Option<String> {
        if self.act.get("name").is_none() {
            return Some(act_id(&self.id));
        }
        self.act["operation"].as_str().map(str::to_owned).or_else(|| self.shown.operation.clone())
    }

    pub fn made_id(&self) -> Option<String> {
        self.operation().map(|operation| made_id(&operation))
    }
}

pub fn new_id(at: i64) -> io::Result<String> {
    let mut random = [0u8; 9];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    Ok(format!("wqm_{at:015}_{}", kuvo_wire::keys::encode(&random)))
}

pub fn stage(store: &Store, entry: &Waiting) -> Result<(), Error> {
    store.change(|| {
        store.put_change(TO_MAIN, &entry.id, entry)?;
        // (Its change can be here before it's known that no answer came.)
        if let Some(made) = entry.made_id().map(|id| store.made(&id)).transpose()?.flatten() {
            mark_made(store, &entry.id, &made.item)?;
        }
        Ok(())
    })
}

/// The main has made it, on `item`. (The record keeps fields this version doesn't know.)
pub fn mark_made(store: &Store, id: &str, item: &str) -> Result<(), Error> {
    let Some(mut kept) = store.kept_change(TO_MAIN, id)? else { return Ok(()) };
    kept["shown"]["made"] = item.into();
    store.put_change(TO_MAIN, id, &kept)
}

/// Every waiting change, oldest first.
pub fn entries(store: &Store) -> Result<Arc<Vec<Waiting>>, Error> {
    Ok(store.view()?.waiting().clone())
}

/// Where a change the main refused is kept, for whoever made it to recover from: a file of its own,
/// never sent again.
pub fn refused(store: &Store, id: &str) -> std::path::PathBuf {
    store.root.join("refused").join(format!("{id}.json"))
}

/// Keep the original record, including fields this version may not know. (Before it stops waiting.)
pub fn keep_refused(store: &Store, id: &str) -> Result<(), Error> {
    let kept = store.kept_change(TO_MAIN, id)?.ok_or(io::ErrorKind::NotFound).map_err(io::Error::from)?;
    let fields = serde_json::from_value(kept).map_err(io::Error::other)?;
    let kept = ObjectFormat::additive("Work Queue change waiting for the main").encode(fields);
    Ok(files::write_atomic(&refused(store, id), &serde_json::to_vec(&kept).map_err(io::Error::other)?)?)
}

pub fn remove(store: &Store, id: &str) -> Result<(), Error> {
    store.remove_change(TO_MAIN, id)
}

/// The waiting changes shown on the items they change, and the items they make, each marked as
/// waiting for the main (`waitingFor`).
pub fn overlay(store: &Store, items: &mut Items) -> Result<(), Error> {
    let mut pending = std::collections::HashSet::new();
    let mut accepted_ids = std::collections::HashMap::<String, String>::new();
    for entry in entries(store)?.iter() {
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
        if let Some(item) = &shown.made {
            if shown.create {
                accepted_ids.insert(shown.item.clone(), item.clone());
            }
            continue;
        }
        // (An item the app adds has its ID from the start. A call sent twice is one change.)
        let added = shown.create && !shown.fixed && index.is_some();
        let again = entry.act.get("name").is_some() && entry.operation().is_some_and(|operation| !pending.insert(operation));
        if added || again {
            continue;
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
        if shown.fields.contains_key("status") {
            crate::queue::turns::hold(&mut item, &crate::queue::turns::Chosen::Waits(entry.at));
        }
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
        use crate::queue::{copies::files::Row, saved::Place};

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
            "notes":[{"at":3,"by":by,"text":"Same","id":"one"}]});
        let copy = |item, made: &str| store.save_items(Place::Copy, vec![Row { made: vec![made_id(made)], ..Row::new("usr_you", item) }], Vec::new()).unwrap();
        copy(item.clone(), "first");
        let shown = store.items().unwrap();
        assert_eq!(shown[0].notes.len(), 2);
        assert_eq!(shown[0].notes[0]["id"], "one");
        assert!(shown[0].waiting);

        item["notes"].as_array_mut().unwrap().push(json!({"at":4,"by":by,"text":"Same","id":"two"}));
        copy(item, "second");
        let shown = store.items().unwrap();
        assert_eq!(shown[0].notes.iter().map(|note| note["id"].as_str().unwrap()).collect::<Vec<_>>(), ["one", "two"]);
        assert!(!shown[0].waiting);
        assert_eq!(entries(&store).unwrap().len(), 2);
        // One kept to send again only once its change was here: its answer never came.
        stage(&store, &Waiting { id: new_id(3).unwrap(), at: 3, ..entries(&store).unwrap()[1].clone() }).unwrap();
        assert_eq!(store.items().unwrap()[0].notes.len(), 2);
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
