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

/// Each row's parent row, where it's drawn under one.
fn placed(rows: &[Value]) -> Vec<Option<usize>> {
    let at: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(at, row)| Some((row["id"].as_str()?, at)))
        .collect();
    let status = |at: usize| rows[at]["status"].as_str().unwrap_or_default();
    let parent_of = |child: usize| {
        let parent = *at.get(rows[child]["parent"].as_str()?)?;
        (parent != child && (status(parent) == status(child) || !status::closed(status(parent))))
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
    let under = placed(rows);
    for (child, parent) in under.iter().enumerate() {
        if let Some(parent) = *parent {
            rows[child]["under"] = rows[parent]["id"].clone();
            rows[child]["depth"] = json!(top(&under, child).1);
        }
    }
}

/// Each lane's count, as it's drawn: the statuses' counts (`statuses`, of every row, each in its own
/// status) with each sub-item of `rows` (the view's, whole) counted in its top parent's lane.
pub(super) fn lanes(rows: &[Value], statuses: &Value) -> Value {
    let mut lanes: HashMap<String, i64> = statuses
        .as_object()
        .into_iter()
        .flatten()
        .map(|(status, count)| (status.clone(), count.as_i64().unwrap_or_default()))
        .collect();
    let under = placed(rows);
    let status = |at: usize| rows[at]["status"].as_str().unwrap_or_default().to_owned();
    for child in 0..rows.len() {
        let (drawn_in, _) = top(&under, child);
        if status(drawn_in) != status(child) {
            *lanes.entry(status(child)).or_default() -= 1;
            *lanes.entry(status(drawn_in)).or_default() += 1;
        }
    }
    json!(
        lanes
            .into_iter()
            .map(|(lane, count)| (lane, count.max(0)))
            .collect::<std::collections::BTreeMap<_, _>>()
    )
}
