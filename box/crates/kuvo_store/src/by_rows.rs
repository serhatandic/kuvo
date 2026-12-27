//! A list as rows, so a change of it saves the rows it changed. What keeps them reads the list whole.

use serde_json::{Map, Value};
use std::{collections::{BTreeMap, HashMap}, io};

/// A list's rows, by part and key, each with its place in the part. Each field of the list is a
/// part: an object's rows go by their names, an array's by their place. The part with no name has a
/// row for each field, with what isn't a list itself, or which kind of list it is.
pub(crate) type Rows = BTreeMap<(String, String), (i64, String)>;

/// How far apart an array's rows are placed, so one that comes between two changes neither.
const APART: i64 = 1 << 20;

/// The list its rows make, none for no rows.
pub(crate) fn value(rows: &Rows) -> io::Result<Option<Value>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let parsed = |json: &str| serde_json::from_str::<Value>(json).map_err(io::Error::from);
    let mut kept = Map::new();
    let mut rows: Vec<_> = rows.iter().map(|((part, key), (place, json))| (part, *place, key, json)).collect();
    // (The part with no name comes first.)
    rows.sort_unstable();
    for (part, _, key, json) in rows {
        if part.is_empty() {
            kept.insert(key.clone(), parsed(json)?);
            continue;
        }
        match kept.get_mut(part) {
            Some(Value::Object(named)) => drop(named.insert(key.clone(), parsed(json)?)),
            Some(Value::Array(list)) => list.push(parsed(json)?),
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("There’s a row of no list: {part}"))),
        }
    }
    Ok(Some(Value::Object(kept)))
}

/// The rows `kept` makes. Those that were in `before` and didn't change are the same.
pub(crate) fn apart(before: &Rows, kept: Option<&Value>) -> Rows {
    let mut rows = Rows::new();
    let Some(fields) = kept.and_then(Value::as_object) else { return rows };
    let mut were: Vec<_> = before.range((String::new(), String::new())..).take_while(|((part, _), _)| part.is_empty())
        .map(|((_, field), (place, _))| (*place, field)).collect();
    were.sort_unstable();
    let names: Vec<_> = fields.keys().cloned().collect();
    for ((field, value), at) in fields.iter().zip(places(&were, &names)) {
        let mut was: Vec<_> = before.range((field.clone(), String::new())..).take_while(|((part, _), _)| part == field)
            .map(|((_, key), (place, json))| (*place, key, json)).collect();
        was.sort_unstable();
        let kind = match value {
            Value::Object(named) => {
                let was: Vec<_> = was.into_iter().map(|(place, key, _)| (place, key)).collect();
                let names: Vec<_> = named.keys().cloned().collect();
                for ((name, value), place) in named.iter().zip(places(&was, &names)) {
                    rows.insert((field.clone(), name.clone()), (place, value.to_string()));
                }
                "{}".to_owned()
            }
            Value::Array(list) => {
                let was: Vec<_> = was.into_iter().map(|(place, _, json)| (place, json)).collect();
                let list: Vec<_> = list.iter().map(Value::to_string).collect();
                for (place, json) in places(&was, &list).into_iter().zip(list) {
                    rows.insert((field.clone(), place.to_string()), (place, json));
                }
                "[]".to_owned()
            }
            other => other.to_string(),
        };
        rows.insert((String::new(), field.clone()), (at, kind));
    }
    rows
}

/// Where each of `list` goes: those that were there keep their place, so one that came or went is
/// the only row to change.
fn places(was: &[(i64, &String)], list: &[String]) -> Vec<i64> {
    let mut at: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, (_, json)) in was.iter().enumerate().rev() {
        at.entry(json).or_default().push(index);
    }
    // (In order: one that moved to before others gets a new place.)
    let mut next = 0;
    let mut kept: Vec<Option<usize>> = list.iter().map(|json| {
        let left = at.get_mut(json.as_str())?;
        while left.last().is_some_and(|index| *index < next) { left.pop(); }
        let index = left.pop()?;
        next = index + 1;
        Some(index)
    }).collect();
    // (One that changed where it stood keeps its place too.)
    let mut before = None;
    for row in 0..kept.len() {
        if kept[row].is_none() {
            let here = before.map_or(0, |index: usize| index + 1);
            let end = kept[row..].iter().flatten().next().copied().unwrap_or(was.len());
            if here < end { kept[row] = Some(here); }
        }
        before = kept[row].or(before);
    }
    let mut places: Vec<i64> = Vec::with_capacity(list.len());
    let mut row = 0;
    while row < kept.len() {
        if let Some(index) = kept[row] {
            places.push(was[index].0);
            row += 1;
            continue;
        }
        let new = kept[row..].iter().take_while(|index| index.is_none()).count();
        let low = places.last().copied().unwrap_or(0);
        let high = kept.get(row + new).copied().flatten().map_or(low + APART * (new as i64 + 1), |index| was[index].0);
        let step = (high - low) / (new as i64 + 1);
        if step == 0 {
            return (1..=list.len() as i64).map(|place| place * APART).collect();
        }
        places.extend((1..=new as i64).map(|each| low + step * each));
        row += new;
    }
    places
}
