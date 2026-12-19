//! A pending agent item has two IDs. Keep the outcome on the sending computer
//! before retiring the create. Later calls can already be on disk, still in
//! flight, or made by another session with the ID it read while offline.
use super::{Error, ObjectFormat, PathBuf, Store, Value, io, json, store};
use serde::{Deserialize, Serialize};

const OUTCOME: ObjectFormat = ObjectFormat::additive("Work Queue pending item outcome");

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(in crate::queue) enum Outcome {
    Created(String),
    Refused(String),
}

fn path(store: &Store, id: &str) -> PathBuf {
    store
        .root
        .join("pending-items")
        .join(format!("{}.json", hex::encode(id)))
}

pub(in crate::queue) fn outcome(store: &Store, id: &str) -> Result<Option<Outcome>, Error> {
    if !store::item_id(id) {
        return Ok(None);
    }
    let Some(record) = OUTCOME.read(&path(store, id))? else {
        return Ok(None);
    };
    let result = serde_json::from_value(Value::Object(record.fields)).map_err(io::Error::other)?;
    if matches!(&result, Outcome::Created(item) if !store::item_id(item)) {
        return Err(io::Error::other("Invalid Work Queue item outcome").into());
    }
    Ok(Some(result))
}

/// A copy with the final ID can hide the provisional row before the
/// acknowledgement arrives. While the create is queued, stage behind it.
pub(in crate::queue) fn known_id(store: &Store, id: &str) -> Result<Option<String>, Error> {
    if !store::item_id(id) {
        return Ok(None);
    }
    if super::entries(store)?
        .iter()
        .any(|entry| entry.shown.fixed && entry.shown.item == id)
    {
        return Ok(Some(id.to_owned()));
    }
    Ok(match outcome(store, id)? {
        Some(Outcome::Created(item)) => Some(item),
        Some(Outcome::Refused(_)) => Some(id.to_owned()),
        None => None,
    })
}

pub(in crate::queue) fn record(store: &Store, id: &str, result: Outcome) -> Result<(), Error> {
    if !store::item_id(id) {
        return Err(io::Error::other("Invalid pending Work Queue item ID").into());
    }
    let file = path(store, id);
    if let Some(previous) = outcome(store, id)? {
        if previous != result {
            return Err(io::Error::other("Conflicting Work Queue item outcomes").into());
        }
        kuvo_store::files::sync_file_through(&file, &store.root)?;
        return Ok(());
    }
    let fields = serde_json::from_value(json!(result)).map_err(io::Error::other)?;
    let bytes = serde_json::to_vec(&OUTCOME.encode(fields)).map_err(io::Error::other)?;
    kuvo_store::files::write_atomic_through(&file, &bytes, &store.root)?;
    Ok(())
}

/// Resolve only item references in the outgoing copy. Text and the original
/// recovery record must survive unchanged, even when they contain the ID.
pub(in crate::queue) fn resolve(store: &Store, act: &mut Value) -> Result<Option<String>, Error> {
    let mut refused = None;
    let mut replace = |value: &mut Value| -> Result<(), Error> {
        if let Some(id) = value.as_str() {
            match outcome(store, id.trim())? {
                Some(Outcome::Created(item)) => *value = item.into(),
                Some(Outcome::Refused(title)) => refused = Some(title),
                None => {}
            }
        }
        Ok(())
    };
    if let Some(rest) = act["path"]
        .as_str()
        .and_then(|s| s.strip_prefix("kuvo/work-queue/items/"))
    {
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let mut reference = Value::from(&rest[..end]);
        replace(&mut reference)?;
        if let Value::String(item) = reference {
            act["path"] = format!("kuvo/work-queue/items/{item}{}", &rest[end..]).into();
        }
    }
    let field = if act.get("name").is_some() {
        "args"
    } else {
        "body"
    };
    if let Some(body) = act.get_mut(field) {
        for name in ["item", "parent", "before", "after"] {
            if let Some(value) = body.get_mut(name) {
                replace(value)?;
            }
        }
        if let Some(value) = body.pointer_mut("/itemRelation/item") {
            replace(value)?;
        }
        for link in body
            .get_mut("relate")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(value) = link.get_mut("item") {
                replace(value)?;
            }
        }
        for value in body
            .get_mut("unrelate")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            replace(value)?;
        }
    }
    Ok(refused)
}
