//! COMPAT(2027-03-11): The summary a computer last told of its own items, before the Work Queue lived on the main
//! (#5340): what's shown of a computer that hasn't sent its items to the main since the update
//! (it's been off, or is still on an older version, which goes on telling), until it has. A computer
//! on this version tells none. (Once every computer has sent its items, this goes.)
//! Goes when all supported peers, clients and rollback releases use the replacement.

use super::{
    labels, status,
    store::{self, Error, Store},
};
use kuvo_peers::{directory::ComputerKey, reach::Standing, session::ComputerKind, setup_lists::View};
use kuvo_store::{
    files,
    format::{Fields, ObjectFormat},
    locks::{OnBusy, StaleLock},
};
use kuvo_wire::keys::encode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

const FORMAT: ObjectFormat = ObjectFormat::additive("Work Queue peer summary");
pub(super) use kuvo_peers::WORK_QUEUE_SNAPSHOTS as FEATURE;

#[derive(Deserialize, Serialize)]
pub(super) struct Told {
    pub id: String,
    pub at: i64,
    pub items: Vec<Value>,
    /// How many of its live and deleted rows the summary leaves out.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub untold: usize,
    /// A digest of every item's last change, told or not: any change makes a new edition, so
    /// another computer knows to ask again for what it shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<Value>>,
    pub owners: Vec<Value>,
    pub labels: Vec<kuvo_setup::QueueLabel>,
    #[serde(flatten)]
    pub numbering: Numbering,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Deserialize, Serialize)]
pub(super) struct Numbering {
    pub kind: ComputerKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary: Option<Authority>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Authority {
    pub key: String,
    pub kind: ComputerKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    #[serde(flatten)]
    told: Told,
    heard: i64,
    latest_at: Option<i64>,
}

fn path(store: &Store, sender: &ComputerKey) -> PathBuf {
    store
        .root
        .join("peers")
        .join(format!("{}.json", encode(sender)))
}

fn read(store: &Store, sender: &ComputerKey) -> Result<Option<Kept>, Error> {
    Ok(store::read(&path(store, sender), FORMAT)?
        .and_then(|fields| serde_json::from_value(Value::Object(fields)).ok()))
}

/// Each number an older computer's summary shows with its title: an import tells an item it had
/// before from a new one with the same number.
pub(super) fn known_numbers(store: &Store) -> Result<std::collections::BTreeMap<u64, String>, Error> {
    let mut found = std::collections::BTreeMap::new();
    for sender in store::queue_files(&store.root.join("peers"))
        .iter()
        .filter_map(|file| kuvo_wire::keys::decode_exact(file.file_stem()?.to_str()?))
    {
        if let Some(kept) = read(store, &sender)? {
            for item in kept.told.items.into_iter().filter(|item| item["source"].is_null()) {
                if let (Some(number), Some(title)) = (store::positive_integer(&item["number"]), item["title"].as_str()) {
                    found.insert(number as u64, title.into());
                }
            }
        }
    }
    Ok(found)
}

/// A computer's items are on the main now: its summary goes.
pub(super) fn forget(store: &Store, sender: &ComputerKey) -> Result<(), Error> {
    match std::fs::remove_file(path(store, sender)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Keep late mail only if the sender reset its clock. Acknowledge duplicates as well.
pub(super) fn keep(
    store: &Store,
    sender: &ComputerKey,
    given: &Value,
    now: i64,
) -> Result<Option<String>, Error> {
    let Some(told) = incoming(given, now) else {
        return Ok(None);
    };
    let _lock = StaleLock::acquire(
        &store.root.join(".told.lock"),
        Duration::from_secs(10),
        Duration::from_secs(3),
        OnBusy::Refuse,
    )?;
    let before = read(store, sender)?;
    if let Some(before) = &before
        && before.told.at > told.at
        && before.told.at - told.at < 600_000
        && before.told.id != told.id
    {
        return Ok(None);
    }
    let id = told.id.clone();
    let latest_at = before.map_or(told.at, |before| {
        told.at
            .max(before.told.at)
            .max(before.latest_at.unwrap_or(told.at))
    });
    let kept = Kept {
        told,
        heard: now,
        latest_at: Some(latest_at),
    };
    let fields = serde_json::from_value::<Fields>(json!(kept)).map_err(io::Error::other)?;
    let bytes = serde_json::to_vec(&FORMAT.encode(fields)).map_err(io::Error::other)?;
    files::write_secret(&path(store, sender), &bytes)?;
    Ok(Some(id))
}

fn incoming(raw: &Value, now: i64) -> Option<Told> {
    let id = raw["id"].as_str()?;
    if !id.strip_prefix("wqt_").is_some_and(|token| {
        (8..=40).contains(&token.len())
            && token
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
    }) {
        return None;
    }
    let at = raw["at"].as_i64()?.min(now);
    let incoming_items = raw["items"].as_array()?;
    let incoming_labels = raw["labels"].as_array()?;
    let mut ids = HashSet::<String>::new();
    let mut rows = |array: &[Value], removed: bool| {
        array
            .iter()
            .filter_map(|item| summary(item, at, removed))
            .filter(|item| {
                item["id"]
                    .as_str()
                    .is_some_and(|id| ids.insert(id.to_owned()))
            })
            .collect::<Vec<_>>()
    };
    let items = rows(incoming_items, false);
    let removed = raw["removed"].as_array().map(|removed| rows(removed, true));
    let owners = store::array(raw.get("owners"))
        .iter()
        .filter_map(owner)
        .collect();
    let labels = incoming_labels
        .iter()
        .take(60)
        .filter_map(|raw| {
            labels::clean_label(
                raw["id"].as_str()?,
                raw["name"].as_str()?,
                raw["color"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    let kind = kind(&raw["kind"]);
    let primary = raw.get("primary").and_then(|value| {
        let key = value["key"].as_str()?;
        kuvo_wire::keys::decode_exact::<32>(key)?;
        let kind = match value["kind"].as_str()? {
            "mac" => ComputerKind::Mac,
            "machine" => ComputerKind::Machine,
            _ => return None,
        };
        Some(Authority {
            key: key.into(),
            kind,
            since: positive_time(&value["since"]),
        })
    });
    Some(Told {
        id: id.into(),
        at,
        items,
        untold: raw["untold"]
            .as_u64()
            .and_then(|count| usize::try_from(count).ok())
            // COMPAT(2027-03-11): Compatibility: a Rust box from before #5334 counts what its copy left out by status
            // (`omittedByStatus`). Remove once no computer sends it.
            // Goes when all supported peers, clients and rollback releases use the replacement.
            .or_else(|| {
                let omitted = raw["omittedByStatus"].as_object()?;
                Some(omitted.values().filter_map(Value::as_u64).map(|count| count.min(u32::MAX as u64) as usize).sum())
            })
            .unwrap_or_default(),
        edition: raw["edition"]
            .as_str()
            .filter(|edition| (1..=64).contains(&edition.len()))
            .map(str::to_owned),
        removed,
        owners,
        labels,
        numbering: Numbering {
            kind,
            primary,
            since: positive_time(&raw["since"]),
            top: number(&raw["top"]),
        },
    })
}

fn kind(value: &Value) -> ComputerKind {
    if value.as_str() == Some("mac") {
        ComputerKind::Mac
    } else {
        ComputerKind::Machine
    }
}

fn number(value: &Value) -> Option<u64> {
    value.as_u64().filter(|n| (1..=999_999).contains(n))
}

fn positive_time(value: &Value) -> Option<i64> {
    value.as_i64().filter(|time| *time > 0)
}

fn words(value: &Value, max: usize) -> String {
    store::limit(&store::plain_name(value.as_str().unwrap_or_default()), max)
}

pub(super) fn owner(raw: &Value) -> Option<Value> {
    let id = raw["owner"].as_str().filter(|id| store::owner_id(id))?;
    let kind = raw["kind"]
        .as_str()
        .filter(|kind| matches!(*kind, "bot" | "you" | "group"))
        .unwrap_or("session");
    let title = raw["title"].is_string().then(|| words(&raw["title"], 200));
    let mut row = json!({"owner":id,"kind":kind,"title":title});
    if let Some(id) = raw["bot"]["id"]
        .as_str()
        .filter(|id| valid_token(id, "bot_"))
    {
        row["bot"] = json!({"id":id,"name":words(&raw["bot"]["name"], 100)});
    }
    if let Some(id) = raw["startedBy"]
        .as_str()
        .filter(|id| valid_token(id, "ses_"))
    {
        row["startedBy"] = id.into();
    }
    Some(row)
}

fn valid_token(id: &str, begins: &str) -> bool {
    id.strip_prefix(begins).is_some_and(|tail| {
        (1..=60).contains(&tail.len()) && tail.bytes().all(|ch| ch.is_ascii_alphanumeric())
    })
}

fn at(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0).max(0.0)
}

fn stamp(raw: &Value) -> Value {
    let by = raw
        .get("by")
        .and_then(store::who)
        .unwrap_or_else(|| json!({"name":"someone else"}));
    json!({"at":at(&raw["at"]),"by":by})
}

pub(super) fn summary(raw: &Value, latest: i64, removed: bool) -> Option<Value> {
    let id = raw["id"].as_str().filter(|id| store::item_id(id))?;
    let owner = raw["owner"].as_str().filter(|id| store::owner_id(id))?;
    if raw["removed"].is_object() != removed {
        return None;
    }
    let title = words(&raw["title"], 200);
    let title = if title.is_empty() { "Untitled" } else { &title };
    let status = raw["status"]
        .as_str()
        .filter(|id| status::STATUSES.iter().any(|status| status.id == *id))
        .unwrap_or("todo");
    let priority = raw["priority"]
        .as_str()
        .filter(|id| status::PRIORITIES.iter().any(|priority| priority.id == *id))
        .unwrap_or("normal");
    let labels = store::array(raw.get("labels"))
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| store::label_id(id))
        .take(20)
        .collect::<Vec<_>>();
    let sessions = store::array(raw.get("sessions")).iter().filter_map(|entry| {
        let id = entry["session"].as_str().filter(|id| valid_token(id, "ses_"))?;
        let title = words(&entry["title"], 200);
        Some(json!({"session":id,"title":if title.is_empty() { "New Session" } else { &title },"working":entry["working"] == true}))
    }).take(20).collect::<Vec<_>>();
    let count = |key: &str| raw[key].as_u64().unwrap_or_default();
    let mut row = json!({"id":id,"owner":owner,"title":title,"status":status,"priority":priority,"order":raw["order"].as_f64().unwrap_or_default(),"labels":labels,"sessions":sessions,
        "created":stamp(&raw["created"]), "updated":stamp(&raw["updated"]), "fileCount":count("fileCount"), "noteCount":count("noteCount"), "linkCount":count("linkCount")});
    if raw["source"]["kind"].is_string() && raw["source"]["ref"].is_string() {
        let source = ["kind", "ref", "url", "host", "id", "name"]
            .into_iter()
            .filter_map(|key| {
                let text = raw["source"][key].as_str()?;
                if key == "url"
                    && raw["source"]["kind"]
                        .as_str()
                        .is_some_and(|kind| kind.starts_with("github"))
                    && !text.starts_with("https://github.com/")
                {
                    return None;
                }
                Some((key.to_owned(), Value::String(store::limit(text, 2000))))
            })
            .collect::<Map<_, _>>();
        row["source"] = source.into();
        let seen = &raw["seen"];
        if let Some(state) = seen["state"].as_str().filter(|state| {
            (1..=20).contains(&state.len())
                && state
                    .bytes()
                    .all(|ch| ch.is_ascii_lowercase() || ch == b'_')
        }) {
            let mut read = json!({"state":state,"at":at(&seen["at"]).min(latest as f64)});
            if seen["checked"].is_number() {
                read["checked"] = json!(at(&seen["checked"]).min(latest as f64));
            }
            if seen["gone"] == true {
                read["gone"] = true.into();
            }
            row["seen"] = read;
            if raw["keptIn"]
                .as_str()
                .is_some_and(|id| status::STATUSES.iter().any(|status| status.id == id))
            {
                row["keptIn"] = raw["keptIn"].clone();
            }
        }
    } else if let Some(number) = number(&raw["number"]) {
        row["number"] = number.into();
    } else {
        row["numberPending"] = true.into();
    }
    if let Some(aliases) = raw["numberAliases"].as_array() {
        let sanitized: Vec<_> = aliases.iter().filter_map(|alias| {
            let setup = alias["setup"].as_str()?;
            let number = number(&alias["number"])?;
            let token = setup.strip_prefix("set_")?;
            if token.len() != 22 || !token.bytes().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-')) { return None; }
            let name = words(&alias["name"], 100);
            Some(json!({"setup":setup,"name":if name.is_empty(){"Earlier setup"}else{&name},"number":number}))
        }).take(20).collect();
        row["numberAliases"] = json!(sanitized);
    }
    let mut progress = Map::new();
    if let Some(value) = raw["progress"]["value"]
        .as_f64()
        .filter(|value| (0.0..=1.0).contains(value))
    {
        progress.insert("value".into(), json!(value));
    }
    if raw["progress"]["note"].is_string() {
        progress.insert("note".into(), words(&raw["progress"]["note"], 300).into());
    }
    if !progress.is_empty() {
        row["progress"] = progress.into();
    }
    if let Some(wanted) = number(&raw["wanted"]) {
        row["wanted"] = wanted.into();
    }
    if raw["doneAt"].is_number() {
        row["doneAt"] = json!(at(&raw["doneAt"]));
    }
    if removed {
        row["removed"] = stamp(&raw["removed"]);
    }
    if let (Some(kind @ ("agent" | "bot")), Some(id)) = (
        raw["assignee"]["kind"].as_str(),
        raw["assignee"]["id"].as_str(),
    ) {
        let name = words(&raw["assignee"]["name"], 100);
        row["assignee"] =
            json!({"kind":kind,"id":id,"name":if name.is_empty() { id } else { &name }});
    }
    if let Some(due) = raw["due"].as_str().map(str::trim).filter(|due| {
        due.parse::<jiff::civil::Date>()
            .is_ok_and(|date| date.to_string() == *due)
    }) {
        row["due"] = due.into();
    }
    if let Some(note) = raw["lastNote"]["text"].as_str() {
        let mut whole = stamp(&raw["lastNote"]);
        whole["text"] = store::limit(note, 500).into();
        row["lastNote"] = whole;
    }
    if let Some(id) = raw["handedBy"].as_str().filter(|id| store::owner_id(id)) {
        row["handedBy"] = id.into();
    }
    if let Some(id) = raw["handing"]["to"]
        .as_str()
        .filter(|id| store::owner_id(id))
    {
        row["handing"] = json!({"to":id,"name":words(&raw["handing"]["name"], 100)});
    }
    for (field, valid, max) in [
        ("handedFrom", store::owner_id as fn(&str) -> bool, 20),
        ("mentionTargets", store::item_id, usize::MAX),
    ] {
        if let Some(values) = raw[field].as_array() {
            let mut seen = HashSet::new();
            row[field] = json!(
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| valid(id) && seen.insert(*id))
                    .take(max)
                    .collect::<Vec<_>>()
            );
        }
    }
    Some(row)
}

#[derive(Default)]
pub(super) struct Elsewhere {
    pub items: Vec<Value>,
    pub removed: Vec<Value>,
    pub owners: Vec<Value>,
    pub labels: Vec<kuvo_setup::QueueLabel>,
    pub computers: Vec<Value>,
    pub pending: Vec<Value>,
}

/// The items of each computer that hasn't sent its own to the main yet, as it last told them: none
/// this computer lists itself (they're on the main), and none of the main's (they're in this
/// computer's copy). A computer whose items this computer's list holds every one of has sent them
/// (and on the main, one whose move it took): what it last told is forgotten, so nothing the main
/// has deleted since comes back from it.
pub(super) fn items_elsewhere(
    store: &Store,
    local: &[Arc<store::Item>],
    view: &View,
    owner_id: &str,
    sessions: &super::sessions::Sessions,
    retired_labels: &[String],
    now: i64,
) -> Result<Elsewhere, Error> {
    let listed: HashSet<_> = local.iter().map(|item| item.id.as_str()).collect();
    let mut merged = Elsewhere::default();
    let mut seen = HashSet::new();
    let mut owners = HashSet::new();
    let mut labels = HashSet::new();
    let mut index = HashMap::new();
    let mut items: Vec<(i64, Value)> = Vec::new();
    let copied = super::copies::files::read_mark(store).map(|mark| mark.main);
    for other in &view.roster.members {
        if copied.as_deref() == Some(encode(&other.key).as_str()) {
            seen.insert(other.key);
            continue;
        }
        let Some(kept) = read(store, &other.key)? else {
            continue;
        };
        seen.insert(other.key);
        let sent = kept.told.items.iter().chain(kept.told.removed.iter().flatten()).all(|item| item["id"].as_str().is_some_and(|id| listed.contains(id)));
        if view.advertises(&other.key, super::items::MOVE_FEATURE)
            && (sent || super::items::moving::took_from(store, &encode(&other.key)))
        {
            forget(store, &other.key)?;
            continue;
        }
        let key = encode(&other.key);
        let computer = json!({"key":key,"name":other.name,"kind":other.kind});
        let standing = view.standing(other.key, now);
        let mut copy = computer.clone();
        copy["at"] = kept.told.at.into();
        if let Standing::Away { last_seen } = standing {
            copy["away"] = last_seen.unwrap_or(kept.heard).into();
        }
        if kept.told.untold > 0 {
            copy["untold"] = kept.told.untold.into();
        }
        let told_at = kept.told.at;
        merged.computers.push(copy);
        let rows = kept.told.items.into_iter().chain(kept.told.removed.into_iter().flatten());
        for mut item in rows {
            let Some(id) = item["id"].as_str().filter(|id| !listed.contains(id)).map(str::to_owned) else {
                continue;
            };
            let newer = |lhs: &Value, a: i64, rhs: &Value, b: i64| {
                let changed_at = |item: &Value| at(&item["updated"]["at"]).max(at(&item["removed"]["at"]));
                changed_at(lhs) > changed_at(rhs) || (changed_at(lhs) == changed_at(rhs) && a > b)
            };
            item["computer"] = computer.clone();
            if standing.away()
                && let Some(sessions) = item["sessions"].as_array_mut()
            {
                for session in sessions {
                    session["working"] = false.into();
                }
            }
            if let Some(&position) = index.get(&id) {
                let (at, item_at): &mut (i64, Value) = &mut items[position];
                if newer(&item, told_at, item_at, *at) {
                    *at = told_at;
                    *item_at = item;
                }
            } else {
                index.insert(id, items.len());
                items.push((told_at, item));
            }
        }
        for owner in kept.told.owners {
            if owner["owner"].as_str().is_some_and(|id| owners.insert(id.to_string())) {
                merged.owners.push(owner);
            }
        }
        for label in kept.told.labels {
            if !retired_labels.contains(&label.id) && labels.insert(label.id.clone()) {
                merged.labels.push(label);
            }
        }
    }
    let visible = |item: &Value| {
        owner_id == "all"
            || item["owner"] == owner_id
            || item["handedBy"] == owner_id
            || store::array(item.get("handedFrom")).iter().any(|id| id == owner_id)
            || (owner_id.starts_with("ses_")
                && item["owner"].as_str().is_some_and(|owned| sessions.under(owner_id, owned)))
            || (item.get("removed").is_none()
                && store::array(item.get("sessions")).iter().any(|session| session["session"] == owner_id))
    };
    let mut named = HashSet::new();
    for (_, item) in items.into_iter().filter(|(_, item)| visible(item)) {
        if let Some(owner) = item["owner"].as_str() {
            named.insert(owner.to_string());
        }
        if let Some(owner) = item["handedBy"].as_str() {
            named.insert(owner.to_string());
        }
        if item.get("removed").is_some() {
            merged.removed.push(item);
        } else {
            merged.items.push(item);
        }
    }
    merged.owners.retain(|row| row["owner"].as_str().is_some_and(|id| named.contains(id)));
    // Waited for: an older computer that tells its items and hasn't yet, and the main while this
    // computer has no copy of it. Any other computer keeps its items on the main and tells none,
    // so there's nothing of its to wait for (it isn't one that "didn't answer").
    let main = view.roster.main;
    let tells = |key: &ComputerKey| {
        Some(*key) == main || (view.advertises(key, FEATURE) && !view.advertises(key, super::copies::FEATURE))
    };
    merged.pending = view
        .pending(FEATURE, |key| seen.contains(key) || !tells(key))
        .into_iter()
        .map(|entry| json!(entry))
        .collect();
    Ok(merged)
}
