//! Where a view's rows are drawn: each sub-item under the parent it's listed beneath, in that
//! parent's lane, whatever its own status, and how many rows each lane draws.
//!
//! A parent holds a sub-item when the parent is listed in the view and open (not Done or Canceled),
//! or when the two are in the same status; a closed parent's open sub-item stays in its own lane,
//! where it's seen. Where parents go round in a ring, above a sub-item or through it, it stays in
//! its own lane.

use super::status;
use serde_json::{Value, json};
use std::collections::HashMap;

/// What says where a row is drawn.
pub(super) struct Spot<'a> {
    pub id: &'a str,
    pub parent: Option<&'a str>,
    pub status: &'a str,
}

/// Each row's parent row, where it's drawn under one.
fn placed(rows: &[Spot<'_>]) -> Vec<Option<usize>> {
    if rows.iter().all(|row| row.parent.is_none()) {
        return vec![None; rows.len()];
    }
    let at: HashMap<&str, usize> = rows.iter().enumerate().map(|(at, row)| (row.id, at)).collect();
    let parent_of = |child: usize| {
        let parent = *at.get(rows[child].parent?)?;
        (parent != child && (rows[parent].status == rows[child].status || !status::closed(rows[parent].status)))
            .then_some(parent)
    };
    (0..rows.len())
        .map(|child| {
            let parent = parent_of(child)?;
            let mut seen = vec![child];
            let mut above = Some(parent);
            while let Some(at) = above {
                if seen.contains(&at) {
                    return None;
                }
                seen.push(at);
                above = parent_of(at);
            }
            Some(parent)
        })
        .collect()
}

/// The top of the rows `child` is drawn under (itself, where it's under none), and how far down.
fn top(under: &[Option<usize>], child: usize) -> (usize, usize) {
    let (mut at, mut depth) = (child, 0);
    while let Some(parent) = under[at] {
        (at, depth) = (parent, depth + 1);
    }
    (at, depth)
}

/// Says on each listed row where it's drawn: `under`, the id of the row it's drawn beneath, and
/// `depth`, how far beneath (only for one drawn under another).
pub(super) fn place(rows: &mut [Value]) {
    let under = placed(&rows.iter().map(|row| Spot {
        id: row["id"].as_str().unwrap_or_default(),
        parent: row["parent"].as_str(),
        status: row["status"].as_str().unwrap_or_default(),
    }).collect::<Vec<_>>());
    for (child, parent) in under.iter().enumerate() {
        if let Some(parent) = *parent {
            rows[child]["under"] = rows[parent]["id"].clone();
            rows[child]["depth"] = json!(top(&under, child).1);
        }
    }
}

/// Each lane's count, as it's drawn: the statuses' counts (`statuses`, of every row, each in its own
/// status) with each sub-item of `rows` (the view's, whole) counted in its top parent's lane.
pub(super) fn lanes(rows: &[Spot<'_>], statuses: &Value) -> Value {
    let mut lanes: HashMap<String, i64> = statuses
        .as_object()
        .into_iter()
        .flatten()
        .map(|(status, count)| (status.clone(), count.as_i64().unwrap_or_default()))
        .collect();
    let under = placed(rows);
    for child in 0..rows.len() {
        let (drawn_in, _) = top(&under, child);
        if rows[drawn_in].status != rows[child].status {
            *lanes.entry(rows[child].status.to_owned()).or_default() -= 1;
            *lanes.entry(rows[drawn_in].status.to_owned()).or_default() += 1;
        }
    }
    json!(
        lanes
            .into_iter()
            .map(|(lane, count)| (lane, count.max(0)))
            .collect::<std::collections::BTreeMap<_, _>>()
    )
}
