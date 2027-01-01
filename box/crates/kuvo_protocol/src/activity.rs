//! Activity pages on the line. A baseline is the unworded page. Only the reader's
//! copy has ages, so the clock can never change the baseline.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    display_words::{self, Direction, TimestampUnit, time_fields},
    section_lines,
};

/// Opt in per topic, never for the setup-wide lists or command output.
pub fn asked(route: &str) -> bool {
    let Some((path, query)) = route.split_once('?') else {
        return false;
    };
    matches!(
        path.split('/').collect::<Vec<_>>().as_slice(),
        ["kuvo", "work", "background" | "subagents", _, "events"] | ["kuvo", "wakes", _, "events"]
    ) && query.split('&').any(|part| part == "changes=fields")
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Change {
    Set(Value),
    Fields(std::collections::BTreeMap<String, Option<Change>>),
    Rows(Vec<Row>),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Row {
    Remove(usize),
    Insert(usize, Value),
    Move(usize, usize),
    Edit(usize, Change),
}

fn key(value: &Value) -> Option<&str> {
    ["id", "session", "letters"]
        .into_iter()
        .find_map(|key| value.get(key)?.as_str())
}

impl Change {
    pub fn between(before: &Value, after: &Value) -> Self {
        match (before, after) {
            (Value::Object(old), Value::Object(new)) => {
                let mut fields = std::collections::BTreeMap::new();
                for (k, v) in new {
                    let change = match old.get(k) {
                        Some(was) if was == v => continue,
                        Some(was) => Self::between(was, v),
                        None => Self::Set(v.clone()),
                    };
                    fields.insert(k.clone(), Some(change));
                }
                for k in old.keys().filter(|k| !new.contains_key(*k)) {
                    fields.insert(k.clone(), None);
                }
                Self::Fields(fields)
            }
            (Value::Array(old), Value::Array(new)) => {
                // Keep the indices relative to the preceding edit. In particular,
                // removing the first row doesn't move every row below it on the wire.
                let mut rows: Vec<_> = old.iter().collect();
                let mut changes = Vec::new();
                let keys: std::collections::HashSet<_> = new.iter().filter_map(key).collect();
                for i in (0..rows.len()).rev() {
                    if key(rows[i]).is_some_and(|k| !keys.contains(k)) {
                        rows.remove(i);
                        changes.push(Row::Remove(i));
                    }
                }
                for (i, value) in new.iter().enumerate() {
                    let found = rows[i..].iter().position(|v| key(v) == key(value));
                    if let Some(offset) = found {
                        if offset != 0 {
                            changes.push(Row::Move(i + offset, i));
                            let row = rows.remove(i + offset);
                            rows.insert(i, row);
                        }
                        if rows[i] != value {
                            changes.push(Row::Edit(i, Self::between(rows[i], value)));
                        }
                    } else {
                        rows.insert(i, value);
                        changes.push(Row::Insert(i, value.clone()));
                    }
                }
                changes.extend((new.len()..rows.len()).rev().map(Row::Remove));
                Self::Rows(changes)
            }
            _ => Self::Set(after.clone()),
        }
    }

    /// The caller discards this page on a missed edit.
    pub fn apply(self, page: &mut Value) -> Option<()> {
        match self {
            Self::Set(value) => *page = value,
            Self::Fields(fields) => {
                let object = page.as_object_mut()?;
                for (name, change) in fields {
                    match change {
                        None => {
                            object.remove(&name)?;
                        }
                        Some(Self::Set(value)) => {
                            object.insert(name, value);
                        }
                        Some(change) => change.apply(object.get_mut(&name)?)?,
                    }
                }
            }
            Self::Rows(edits) => {
                let rows = page.as_array_mut()?;
                for edit in edits {
                    match edit {
                        Row::Remove(i) if i < rows.len() => {
                            rows.remove(i);
                        }
                        Row::Insert(i, row) if i <= rows.len() => rows.insert(i, row),
                        Row::Move(from, to) if from < rows.len() && to < rows.len() => {
                            let row = rows.remove(from);
                            rows.insert(to, row);
                        }
                        Row::Edit(i, change) => change.apply(rows.get_mut(i)?)?,
                        _ => return None,
                    }
                }
            }
        }
        Some(())
    }
}

/// Same clock and words on both sides, including a new box serving an older reader.
pub fn words(page: &mut Value, now: f64) -> Option<i64> {
    if page.get("wakes").is_some() {
        return word_schedule(page, now);
    }
    let mut due = None;
    let mut soonest = |at: Option<i64>| due = due.into_iter().chain(at).min();
    for (rows, field) in [
        ("active", "since"),
        ("done", "started"),
        ("done", "ended"),
        ("finished", "ended"),
    ] {
        for row in page
            .get_mut(rows)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            soonest(time_fields(
                row,
                field,
                TimestampUnit::Milliseconds,
                now,
                Direction::Past,
            ));
        }
    }
    if let Some(commands) = page.get_mut("commands").and_then(Value::as_array_mut) {
        let (line, at) = commands_line(commands, now);
        page["commandsLine"] = json!(line);
        soonest(at);
    }
    if let Some(activity) = page.get_mut("activity") {
        for rows in ["sessions", "lastSeenSessions"] {
            for row in activity
                .get_mut(rows)
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                // A quiet status supplied by the box in place of an age
                // stays the same on every clock tick.
                if row.get("since").is_none() && row["sinceShort"].is_string() {
                    continue;
                }
                soonest(time_fields(
                    row,
                    "since",
                    TimestampUnit::Milliseconds,
                    now,
                    Direction::Past,
                ));
            }
        }
        if let Some(ended) = activity["lastFinished"].as_f64() {
            let (line, at) = section_lines::sessions(
                section_lines::Sessions {
                    last_ended: Some(ended),
                    ended: activity["line"]["count"].as_u64().unwrap_or_default() as usize,
                    ..Default::default()
                },
                now,
            );
            activity["line"] = json!(line);
            soonest(at);
        }
        if let (Some(name), Some(seen)) = (
            activity["awayName"].as_str(),
            activity["awaySince"].as_f64(),
        ) {
            let (words, at) = away(name, seen, now);
            activity["awayWords"] = json!(words);
            soonest(at);
        }
    }
    due
}

pub fn away(name: &str, seen: f64, now: f64) -> (String, Option<i64>) {
    let seen = display_words::age(seen, now);
    let words = seen.as_ref().map_or_else(
        || "away".to_owned(),
        |seen| format!("last seen {}", seen.words),
    );
    (
        format!("{name} {words}"),
        seen.and_then(|seen| seen.changes_at),
    )
}

pub fn word_schedule(value: &mut Value, now: f64) -> Option<i64> {
    use crate::display_words::{Direction, TimestampUnit, time_fields};
    let mut next = time_fields(
        value,
        "next",
        TimestampUnit::Seconds,
        now,
        Direction::Future,
    );
    for (key, raw) in [("wakes", "due"), ("watches", "next")] {
        for row in value
            .get_mut(key)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            next = next
                .into_iter()
                .chain(time_fields(
                    row,
                    raw,
                    TimestampUnit::Seconds,
                    now,
                    Direction::Future,
                ))
                .min();
        }
    }
    if value.get("wakes").is_some() {
        let (line, changes_at) = line(value, now);
        value["line"] = json!(line);
        next = next.into_iter().chain(changes_at).min();
    }
    next
}

/// Its Wake-ups on one line, what comes next first.
fn line(listing: &Value, now: f64) -> crate::section_lines::Said {
    let rows = |key: &str| listing[key].as_array().into_iter().flatten();
    let summary = |row: &'_ Value| row["summary"].as_str().unwrap_or("Wake-up").to_owned();
    let wakes: Vec<(f64, String)> = rows("wakes")
        .filter_map(|wake| Some((wake["due"].as_f64()? * 1000., summary(wake))))
        .collect();
    let watches: Vec<String> = rows("watches").map(summary).collect();
    let waiting = rows("watches")
        .filter(|watch| watch["waits"]["allow"].is_object())
        .count();
    crate::section_lines::wakes(
        &wakes
            .iter()
            .map(|(due, summary)| (*due, summary.as_str()))
            .collect::<Vec<_>>(),
        &watches.iter().map(String::as_str).collect::<Vec<_>>(),
        waiting,
        listing["paused"] == json!(true),
        now,
    )
}

/// Its commands, each since when in words, and all of them on one line; and when those words next
/// change (Unix ms).
pub fn commands_line(commands: &mut [Value], now: f64) -> section_lines::Said {
    let mut due = commands
        .iter_mut()
        .filter_map(|row| {
            time_fields(
                row,
                "started",
                TimestampUnit::Milliseconds,
                now,
                Direction::Past,
            )
        })
        .min();
    let running: Vec<(&str, f64)> = commands
        .iter()
        .map(|row| {
            (
                row["title"].as_str().unwrap_or_default(),
                row["started"].as_f64().unwrap_or_default(),
            )
        })
        .collect();
    let (line, changes_at) = section_lines::commands(&running, now);
    due = due.into_iter().chain(changes_at).min();
    (line, due)
}
