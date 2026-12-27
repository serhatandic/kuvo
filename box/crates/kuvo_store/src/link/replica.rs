//! A member forwards the exact envelope the main signed. Keep slices of the
//! original bytes, including any unknown data and whitespace between values.
//! Only the setup owner can verify the signature and decide to forward it.
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io};

#[derive(Deserialize)]
struct Signed<'a> {
    #[serde(borrow)]
    body: Body<'a>,
}

#[derive(Deserialize)]
struct Body<'a> {
    #[serde(borrow, default)]
    replica: BTreeMap<String, &'a RawValue>,
    #[serde(borrow, default)]
    outcomes: BTreeMap<String, &'a RawValue>,
}

// Borrow the exact spelling of the choices and the retained edits. A
// separator or a change of position must not make an old edit a new piece.
// A field goes with its name, so each is one piece in every version.
fn choice_boundaries(kind: &str, raw: &RawValue, bytes: &[u8], ends: &mut Vec<usize>) {
    fn object(raw: &RawValue) -> BTreeMap<String, &RawValue> {
        serde_json::from_str(raw.get()).unwrap_or_default()
    }
    let start = |part: &RawValue| part.get().as_ptr() as usize - bytes.as_ptr() as usize;
    let end = |part: &RawValue| start(part) + part.get().len();
    let fields = |map: &RawValue, ends: &mut Vec<usize>| {
        let fields = object(map);
        if !fields.is_empty() {
            ends.push(start(map) + 1);
            ends.extend(fields.values().map(|field| end(field)));
        }
    };
    let entry = object(raw);
    if kind == "setupChoices"
        && let Some(value) = entry.get("value")
    {
        fields(value, ends);
    }
    let Some(edits) = entry.get("offlineEdits") else {
        return;
    };
    let history = object(edits);
    if let Some(extra) = history.get("additions") {
        fields(extra, ends);
    }
    for list in ["versions", "choices", "receipts"] {
        let Some(items) = history.get(list) else {
            continue;
        };
        let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(items.get()) else {
            continue;
        };
        for item in items {
            ends.extend([start(item), end(item)]);
            if list == "versions"
                && let Some(map) = object(item).get("fields")
            {
                fields(map, ends);
            }
        }
    }
}

fn pieces(bytes: &[u8]) -> Vec<&[u8]> {
    let Ok(Signed { body }) = serde_json::from_slice(bytes) else {
        return vec![bytes];
    };
    // Separate the changing envelope (in particular its sequence number)
    // from the first value, even if that one never changes.
    let mut ends: Vec<_> = body
        .replica
        .values()
        .chain(body.outcomes.values())
        .map(|raw| {
            let text = raw.get();
            text.as_ptr() as usize - bytes.as_ptr() as usize + text.len()
        })
        .collect();
    if let Some(first) = body
        .replica
        .values()
        .chain(body.outcomes.values())
        .map(|raw| raw.get().as_ptr() as usize - bytes.as_ptr() as usize)
        .min()
    {
        ends.push(first);
    }
    for (kind, entry) in &body.replica {
        choice_boundaries(kind, entry, bytes, &mut ends);
    }
    ends.push(bytes.len());
    ends.sort_unstable();
    ends.dedup();
    let mut start = 0;
    ends.into_iter()
        .map(|end| {
            let part = &bytes[start..end];
            start = end;
            part
        })
        .collect()
}

pub(super) fn replace(db: &Connection, value: Option<&Value>) -> rusqlite::Result<()> {
    let Some(value) = value else {
        return db.execute_batch("DELETE FROM replica; DELETE FROM piece");
    };
    let mut envelope = value.clone();
    let mut ids = Vec::new();
    if let Some(bytes) = value["d"].as_str().and_then(|d| BASE64.decode(d).ok()) {
        envelope.as_object_mut().unwrap().shift_remove("d");
        let mut find = db.prepare_cached("SELECT id FROM piece WHERE digest=?1 AND bytes=?2")?;
        let mut add =
            db.prepare_cached("INSERT OR REPLACE INTO piece(digest,bytes) VALUES(?1,?2)")?;
        for part in pieces(&bytes) {
            let digest: [u8; 32] = Sha256::digest(part).into();
            let id: i64 = match find
                .query_row(params![digest, part], |row| row.get(0))
                .optional()?
            {
                Some(id) => id,
                None => add.insert(params![digest, part])?,
            };
            ids.push(id);
        }
    }
    let order = serde_json::to_string(&ids).unwrap();
    db.execute(
        "INSERT OR REPLACE INTO replica VALUES (1,?1,?2)",
        params![envelope.to_string(), order],
    )?;
    db.execute(
        "DELETE FROM piece WHERE id NOT IN (SELECT value FROM json_each(?1))",
        [&order],
    )?;
    Ok(())
}

pub(super) fn read(db: &Connection) -> io::Result<Option<Value>> {
    let data: Option<(String, String)> = db
        .query_row(
            "SELECT envelope, pieces FROM replica WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(crate::sqlite::Error::from)?;
    let Some((envelope, order)) = data else {
        return Ok(None);
    };
    let Ok(mut envelope) = serde_json::from_str::<Value>(&envelope) else {
        return Ok(None);
    };
    let Ok(order) = serde_json::from_str::<Vec<i64>>(&order) else {
        return Ok(None);
    };
    if !order.is_empty() {
        let Some(object) = envelope.as_object_mut() else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        let mut find = db
            .prepare_cached("SELECT digest, bytes FROM piece WHERE id=?1")
            .map_err(crate::sqlite::Error::from)?;
        for id in order {
            let part: Option<(Vec<u8>, Vec<u8>)> = find
                .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .map_err(crate::sqlite::Error::from)?;
            let Some((digest, part)) = part else {
                return Ok(None);
            };
            if Sha256::digest(&part)[..] != digest {
                return Ok(None);
            }
            bytes.extend(part);
        }
        object.insert("d".into(), Value::String(BASE64.encode(bytes)));
    }
    Ok(Some(envelope))
}
