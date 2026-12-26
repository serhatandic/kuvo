//! The line owns a start until its native agent accepts it. Keep the IDs
//! of requests in the same send beyond the line's lifetime: Undo can remove
//! their carrier even after a native reset. The transcript remains the only
//! copy of their text, origin and files.
use super::saw_prompt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{collections::HashSet, io, path::Path};

type Agent = Map<String, Value>;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Prepared,
    Handed,
    Proven,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    carried: Vec<String>,
    phase: Phase,
}

// A logical turn can have several native attempts. Only the last one
// may still be open. An earlier answer survives a switch or a refusal.
pub(in crate::session_store) fn validate(saved: &Value) -> Result<(), String> {
    let entries = saved
        .as_object()
        .ok_or("promptReceipts must be an object")?;
    for (id, attempts) in entries {
        Vec::<Receipt>::deserialize(attempts).map_err(|e| format!("promptReceipts.{id}: {e}"))?;
    }
    Ok(())
}

fn attempts(agent: &Agent, turn: &str) -> Vec<Receipt> {
    agent
        .get("promptReceipts")
        .and_then(|saved| saved.get(turn))
        .map(|value| Vec::deserialize(value).expect("validated receipts"))
        .unwrap_or_default()
}

fn put(agent: &mut Agent, turn: &str, attempts: Vec<Receipt>) -> bool {
    if attempts.is_empty() {
        return agent
            .get_mut("promptReceipts")
            .and_then(Value::as_object_mut)
            .and_then(|saved| saved.remove(turn))
            .is_some();
    }
    let saved = agent.entry("promptReceipts").or_insert_with(|| json!({}));
    let value = json!(attempts);
    if saved[turn] == value {
        return false;
    }
    saved[turn] = value;
    true
}

pub(super) fn proven(agent: &Agent, turn: &str) -> bool {
    attempts(agent, turn)
        .iter()
        .any(|r| r.phase == Phase::Proven)
}

pub(super) fn carried(agent: &Agent, turn: &str) -> impl Iterator<Item = String> {
    attempts(agent, turn)
        .into_iter()
        .filter(|r| r.phase != Phase::Proven)
        .flat_map(|r| r.carried)
}

pub(super) fn prepare(
    agent: &mut Agent,
    provider: &str,
    thread: Option<String>,
    turn: &str,
    requests: &[Value],
) -> bool {
    let mut saved = attempts(agent, turn);
    saved.retain(|r| r.phase == Phase::Proven);
    saved.push(Receipt {
        agent: provider.to_owned(),
        thread,
        message: None,
        phase: Phase::Prepared,
        carried: requests
            .iter()
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect(),
    });
    put(agent, turn, saved)
}

pub(in crate::session_store) fn handing(agent: &mut Agent, turn: &str, message: &str) {
    let mut saved = attempts(agent, turn);
    if let Some(last) = saved.last_mut().filter(|r| r.phase == Phase::Prepared) {
        last.phase = Phase::Handed;
        last.message = Some(message.to_owned());
        put(agent, turn, saved);
    }
}

pub(in crate::session_store) fn missed(agent: &mut Agent, turn: &str) {
    let mut saved = attempts(agent, turn);
    saved.retain(|r| r.phase == Phase::Proven);
    if saved.is_empty() {
        super::remember(agent, turn);
    }
    put(agent, turn, saved);
}

// Retire only this attempt's requests. A later steer may also be owed.
// A partial answer counts even if a retry needs a new native conversation.
pub(super) fn received(agent: &mut Agent, provider: &str, turn: &str, partial: bool) -> bool {
    let mut saved = attempts(agent, turn);
    let current = saved.last_mut().filter(|r| r.agent == provider);
    let mut changed = false;
    if let Some(mut pending) = agent.remove("missedPrompts") {
        let ids = pending
            .as_array_mut()
            .expect("validated list of message IDs");
        let before = ids.len();
        ids.retain(|id| {
            id != turn
                && !current
                    .as_ref()
                    .is_some_and(|r| r.carried.iter().any(|prior| id == prior))
        });
        changed = before != ids.len();
        if !ids.is_empty() {
            agent.insert("missedPrompts".into(), pending);
        }
    }
    if let Some(current) = current {
        current.phase = Phase::Proven;
    } else if partial {
        saved.push(Receipt {
            agent: provider.to_owned(),
            thread: None,
            message: None,
            carried: Vec::new(),
            phase: Phase::Proven,
        });
    }
    if !partial {
        saved.retain(|r| !r.carried.is_empty());
    }
    put(agent, turn, saved) || changed
}

pub(super) fn confirm(
    folder: &Path,
    agent: &mut Agent,
    provider: &str,
    turn: &str,
) -> io::Result<bool> {
    let mut changed = received(agent, provider, turn, true);
    if let Some(slot) = agent
        .get_mut("threads")
        .and_then(|threads| threads.get_mut(provider))
        && !slot["seen"]
            .as_str()
            .map(|seen| saw_prompt(folder, seen, turn))
            .transpose()?
            .unwrap_or(false)
    {
        slot["seen"] = json!(turn);
        changed = true;
    }
    Ok(changed)
}

// Beta 104 knows the queue's native receipt but not the carried IDs. It
// removes a confirmed start, leaving its user row. A cancellation takes
// the row away too. Never infer receipt from a later history cursor.
pub(super) fn reconcile(
    folder: &Path,
    agent: &mut Agent,
    current: &str,
    waiting: &[String],
) -> io::Result<bool> {
    let retired: Vec<_> = agent
        .get("promptReceipts")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, _)| id.as_str() != current && !waiting.contains(id))
        .filter_map(|(id, records)| {
            let last = records.as_array()?.last()?;
            let provider = last["agent"].as_str()?;
            (last["phase"] == "handed").then(|| (id.clone(), provider.to_owned()))
        })
        .collect();
    let mut changed = false;
    for (id, provider) in retired {
        if super::super::read_row(folder, &id)?.is_some_and(|row| row["type"] == "user") {
            changed |= confirm(folder, agent, &provider, &id)?;
        } else {
            changed |= put(agent, &id, Vec::new());
        }
    }
    Ok(changed)
}

// A downgrade can also *start* a new turn. Beta 104 attaches earlier
// requests as history. Its checkpoint identifies the exact range it used.
// Count it only with a successful reply and the whole request in that range.
// A current checkpoint always has tracksDelivery and uses explicit receipts.
pub(super) fn legacy_handover(
    folder: &Path,
    agent: &mut Agent,
    waiting: &[String],
) -> io::Result<bool> {
    let Some(owed) = agent.get("missedPrompts").and_then(Value::as_array) else {
        return Ok(false);
    };
    let mut delivered = Vec::new();
    for id in owed
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| !waiting.iter().any(|w| w == id))
    {
        for (provider, slot) in agent
            .get("threads")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let Some(seen) = slot["seen"].as_str() else {
                continue;
            };
            if seen == id || !saw_prompt(folder, seen, id)? {
                continue;
            }
            let rows = super::after(folder, Some(id))?;
            let Some(end) = rows.iter().position(|row| row["id"] == seen) else {
                continue;
            };
            let Some(carrier) = rows[..=end].iter().enumerate().find_map(|(at, row)| {
                let turn = row["id"].as_str()?;
                let checkpoint = &slot["beforePrompts"][turn];
                (row["type"] == "user"
                    && checkpoint.is_object()
                    && checkpoint["tracksDelivery"] != true
                    && !super::list(&checkpoint["seenSteers"]).any(|item| item == id)
                    && rows[at + 1..=end]
                        .iter()
                        .find(|row| row["type"] == "idle")
                        .is_some_and(|row| row["outcome"] == "succeeded"))
                .then_some(turn)
            }) else {
                continue;
            };
            let checkpoint = &slot["beforePrompts"][carrier];
            let before = super::after(folder, checkpoint["seen"].as_str())?;
            let Some(at) = before.iter().position(|row| row["id"] == carrier) else {
                continue;
            };
            let Some(row) = before[..at].iter().find(|row| row["id"] == id) else {
                continue;
            };
            let names = super::Names::new();
            let Some(item) = super::items(std::slice::from_ref(row), false, &names).pop() else {
                continue;
            };
            let history = super::handover(&before[..at], &[], &names, provider, false);
            if history.is_some_and(|text| text.contains(&item.render())) {
                delivered.push((provider.clone(), carrier.to_owned(), row.clone()));
                break;
            }
        }
    }
    for (provider, carrier, row) in &delivered {
        prepare(agent, provider, None, carrier, std::slice::from_ref(row));
        received(agent, provider, carrier, false);
    }
    Ok(!delivered.is_empty())
}

pub(in crate::session_store) fn remove(agent: &mut Agent, removed: &HashSet<&str>) -> bool {
    let mut changed = false;
    if let Some(Value::Array(ids)) = agent.get_mut("missedPrompts") {
        let before = ids.len();
        ids.retain(|id| id.as_str().is_some_and(|id| !removed.contains(id)));
        changed = ids.len() != before;
    }
    if agent.contains_key("promptReceipts") {
        for turn in removed {
            for receipt in attempts(agent, turn)
                .into_iter()
                .filter(|r| r.phase == Phase::Proven)
            {
                for id in receipt.carried {
                    if !removed.contains(id.as_str()) {
                        super::remember(agent, &id);
                    }
                }
            }
            changed |= put(agent, turn, Vec::new());
        }
    }
    changed
}
