//! All versions of a choice refer to the same saved field until it changes.
//! Keep the order in the parent so dropping the oldest version doesn't move
//! the others. These local row numbers never enter a signed document.
use super::{Group, Value, invalid, io};
use std::collections::HashMap;

const LISTS: [&str; 3] = ["versions", "choices", "receipts"];

struct Table {
    ids: HashMap<String, u64>,
    next: u64,
    rows: Group,
}

impl Table {
    fn from(old: &Group) -> Option<Self> {
        let ids: HashMap<_, _> = old
            .iter()
            .map(|(id, json)| Some((json.clone(), id.parse::<u64>().ok()?)))
            .collect::<Option<_>>()?;
        let next = ids
            .values()
            .max()
            .copied()
            .unwrap_or_default()
            .checked_add(1)?;
        Some(Self {
            ids,
            next,
            rows: Group::new(),
        })
    }

    fn keep(&mut self, json: String) -> Value {
        let id = *self.ids.entry(json.clone()).or_insert_with(|| {
            let id = self.next;
            self.next += 1;
            id
        });
        self.rows.insert(id.to_string(), json);
        Value::from(id)
    }

    fn fields(&mut self, value: &mut Value) -> Option<()> {
        let mut ids = Vec::new();
        for pair in value.as_object()? {
            ids.push(self.keep(serde_json::to_string(&pair).ok()?));
        }
        *value = Value::Array(ids);
        Some(())
    }
}

// An unfamiliar layout stays whole, just like any unknown shared kind.
pub(super) fn split(
    entry: &Value,
    fields: &Group,
    edits: &Group,
) -> Option<(String, Group, Group)> {
    let mut header = entry.clone();
    let mut fields = Table::from(fields)?;
    let mut edits = Table::from(edits)?;
    fields.fields(header.get_mut("value")?)?;
    if let Some(history) = header.get_mut("offlineEdits") {
        if let Some(extra) = history.get_mut("additions") {
            fields.fields(extra)?;
        }
        for list in LISTS {
            let Some(items) = history.get_mut(list) else {
                continue;
            };
            for item in items.as_array_mut()? {
                if list == "versions"
                    && let Some(map) = item.get_mut("fields")
                {
                    fields.fields(map)?;
                }
                *item = edits.keep(item.to_string());
            }
        }
    }
    // With no references, leave even the empty maps as they are.
    (!fields.rows.is_empty() || !edits.rows.is_empty())
        .then(|| (header.to_string(), fields.rows, edits.rows))
}

fn lookup<T: serde::de::DeserializeOwned>(rows: &Group, id: &Value) -> io::Result<T> {
    let row = rows
        .get(&id.to_string())
        .ok_or_else(|| invalid("is missing a choice or its history"))?;
    Ok(serde_json::from_str(row)?)
}

fn expand(fields: &Group, value: &mut Value) -> io::Result<()> {
    let ids = value
        .as_array()
        .ok_or_else(|| invalid("has a damaged choice list"))?;
    *value = Value::Object(
        ids.iter()
            .map(|id| lookup::<(String, Value)>(fields, id))
            .collect::<io::Result<_>>()?,
    );
    Ok(())
}

pub(super) fn join(entry: &mut Value, fields: &Group, edits: &Group) -> io::Result<()> {
    expand(
        fields,
        entry
            .get_mut("value")
            .ok_or_else(|| invalid("is missing its choice list"))?,
    )?;
    if let Some(history) = entry.get_mut("offlineEdits") {
        if let Some(extra) = history.get_mut("additions") {
            expand(fields, extra)?;
        }
        for list in LISTS {
            let Some(items) = history.get_mut(list) else {
                continue;
            };
            for item in items
                .as_array_mut()
                .ok_or_else(|| invalid("has a damaged choice history"))?
            {
                *item = lookup(edits, item)?;
                if list == "versions"
                    && let Some(map) = item.get_mut("fields")
                {
                    expand(fields, map)?;
                }
            }
        }
    }
    Ok(())
}
