//! The time and size words on the queue's client replies. Compute after merging:
//! a peer's last summary may be old, but its raw timestamps aren't.

use kuvo_protocol::display_words::{Direction, TimestampUnit, size_fields, time_fields};
use serde_json::Value;

fn stamp(row: &mut Value, now: f64) -> Option<i64> {
    time_fields(row, "at", TimestampUnit::Milliseconds, now, Direction::Past)
}

pub(in crate::queue) fn item(row: &mut Value, now: f64) -> Option<i64> {
    let mut next = None;
    let mut say = |row: &mut Value| {
        next = next.into_iter().chain(stamp(row, now)).min();
    };
    for key in ["created", "updated", "removed", "lastNote"] {
        if let Some(stamped) = row.get_mut(key) {
            say(stamped);
        }
    }
    for key in ["activity", "notes", "events", "files", "handed"] {
        for entry in row
            .get_mut(key)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            say(entry);
            if key == "files" {
                size_fields(entry);
            }
        }
    }
    next
}

pub(in crate::queue) fn list(value: &mut Value, now: f64) -> Option<i64> {
    let mut next = None;
    for key in ["items", "removed"] {
        for row in value
            .get_mut(key)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            next = next.into_iter().chain(item(row, now)).min();
        }
    }
    next
}
