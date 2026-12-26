//! The line owns a start until its native agent accepts it. Keep the IDs
//! of requests in the same send beyond the line's lifetime: Undo can remove
//! their carrier even after a native reset. No payload is copied into
//! agent.json. A pending delivery in the line still has its full input.
use super::saw_prompt;
use crate::inbox::Start;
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

pub(in crate::session_store) fn proven(agent: &Agent, turn: &str) -> bool {
    attempts(agent, turn)
        .iter()
        .any(|r| r.phase == Phase::Proven)
}

/// No agent had what the turn starts with, and it's owed to the next one: an attempt that was
/// taken back can't be written any more. (A turn its agent began itself, or that an earlier Kuvo
/// left to be tried again, has no receipts, and owes nothing.)
pub(in crate::session_store) fn owed(agent: &Agent, turn: &str) -> bool {
    !proven(agent, turn) && agent.get("missedPrompts").and_then(Value::as_array)
        .is_some_and(|ids| ids.iter().any(|id| id == turn))
}

pub(in crate::session_store) fn carried(agent: &Agent, turn: &str) -> impl Iterator<Item = String> {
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

/// An outcome always belongs to the specific attempt. No response, a
/// transport error, and a missing positive-only receipt are all Unknown.
/// Only the owner of a cancelled preparation or a native refusal can
/// report NotSent. The line keeps Unknown until proof or Send Again.
#[derive(Clone, PartialEq)]
pub(in crate::session_store) enum Resolution {
    NotSent(Proof),
    Unknown(Start),
    Received { provider: String, partial: bool },
}

/// Only an explicit negative answer can release a write already in flight.
/// A Stop can only cancel a preparation.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::session_store) enum Proof {
    BeforeWrite,
    Refused,
}

/// The only transition out of outstanding. A native write binds the
/// complete batch to the receipt in the line before the adapter can run.
/// A refusal releases only this attempt, never an earlier answer.
pub(in crate::session_store) fn settle(agent: &mut Agent, turn: &str, outcome: &Resolution) -> bool {
    let mut saved = attempts(agent, turn);
    match outcome {
        Resolution::Unknown(start) => {
            let Some(last) = saved.last_mut().filter(|r| r.phase == Phase::Prepared) else {
                return false;
            };
            last.phase = Phase::Handed;
            last.message = start.handed.first().cloned();
            last.thread.clone_from(&start.thread);
        }
        Resolution::NotSent(proof) => {
            if *proof == Proof::BeforeWrite && saved.last().is_some_and(|r| r.phase == Phase::Handed) {
                return false;
            }
            saved.retain(|r| r.phase == Phase::Proven);
            if saved.is_empty() {
                let changed = remember(agent, turn);
                return put(agent, turn, saved) || changed;
            }
        }
        Resolution::Received { provider, partial } => {
            return received(agent, saved, provider, turn, *partial);
        }
    }
    put(agent, turn, saved)
}

fn remember(agent: &mut Agent, id: &str) -> bool {
    let ids = agent.entry("missedPrompts").or_insert_with(|| json!([]));
    if let Some(ids) = ids.as_array_mut() && !ids.iter().any(|kept| kept == id) {
        ids.push(json!(id));
        return true;
    }
    false
}

/// A previous reply on the original turn cannot answer for a continuation.
pub(super) fn confirmed(agent: &Agent, start: &Start) -> bool {
    start.carrier.as_ref().is_some_and(|carrier| attempts(agent, carrier).iter().any(|r| {
        r.phase == Phase::Proven && r.message.as_ref() == start.handed.first()
            && r.agent == crate::accounts::Provider::slot(&start.agent) && r.thread == start.thread
    }))
}

// Retire only this attempt's requests. A later steer may also be owed.
// A partial answer counts even if a retry needs a new native conversation.
fn received(agent: &mut Agent, mut saved: Vec<Receipt>, provider: &str, turn: &str, partial: bool) -> bool {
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

/// An accepted steer can come after the last prompt the agent saw.
/// Keep its ID until the conversation cursor catches up.
pub(in crate::session_store) fn seen_steer(slot: &mut Map<String, Value>, id: &str) -> bool {
    let seen = slot.entry("seenSteers").or_insert_with(|| json!([]));
    if let Some(ids) = seen.as_array_mut() && !ids.iter().any(|prior| prior == id) {
        ids.push(json!(id));
        return true;
    }
    false
}

pub(super) fn confirm(
    folder: &Path,
    agent: &mut Agent,
    provider: &str,
    turn: &str,
) -> io::Result<bool> {
    let batch = carried(agent, turn).collect::<Vec<_>>();
    let mut changed = settle(agent, turn, &Resolution::Received { provider: provider.to_owned(), partial: true });
    if let Some(slot) = agent
        .get_mut("threads")
        .and_then(|threads| threads.get_mut(provider))
        .and_then(Value::as_object_mut)
    {
        if !slot
            .get("seen")
            .and_then(Value::as_str)
            .map(|seen| saw_prompt(folder, seen, turn))
            .transpose()?
            .unwrap_or(false)
        {
            slot.insert("seen".into(), json!(turn));
            changed = true;
        }
        // A resumed turn can carry a steer from *after* its original
        // prompt. Advancing to that prompt alone would repeat the steer.
        for id in batch {
            changed |= seen_steer(slot, &id);
        }
        changed |= super::prune_steers(folder, slot)?;
    }
    Ok(changed)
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
                        remember(agent, &id);
                    }
                }
            }
            changed |= put(agent, turn, Vec::new());
        }
    }
    changed
}
