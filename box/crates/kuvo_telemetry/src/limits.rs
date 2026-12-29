//! Turns that stopped at a usage limit, waiting to see how the next turn you start follows them.
//! Kept across restarts while sharing is on, keyed by conversation; only the agent's fixed word
//! and a hash of the model id are kept, never the provider or model name.

use std::{collections::BTreeMap, sync::Mutex};

use serde::{Deserialize, Serialize};

use crate::{
    catalog::{Agent, LimitChoice},
    store::Store,
    values::Word as _,
};

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    model_hash: String,
    at: u64,
}

#[derive(Clone)]
struct Waiting {
    agent: Option<Agent>,
    model_hash: String,
    at: u64,
}

/// `None`: not read from disk yet this run.
static WAITING: Mutex<Option<BTreeMap<String, Waiting>>> = Mutex::new(None);

fn current() -> Option<&'static Store> {
    let analytics = crate::send::current()?;
    analytics.status().sending.then(|| analytics.store())
}

/// A stable 64-bit FNV-1a hash of the model id, as 16 lowercase hex digits.
fn model_hash(model: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in model.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn with_waiting<T>(apply: impl FnOnce(&mut BTreeMap<String, Waiting>) -> T) -> Option<T> {
    let mut waiting = WAITING.lock().ok()?;
    if waiting.is_none() {
        let mut loaded = BTreeMap::new();
        if let Some(store) = current()
            && let Some(kept) = store.read_named::<Vec<Pending>>("limits.json")
        {
            for entry in kept {
                if entry.model_hash.is_empty() {
                    continue;
                }
                loaded.insert(
                    entry.session,
                    Waiting {
                        agent: entry.agent.as_deref().and_then(|name| name.parse().ok()),
                        model_hash: entry.model_hash,
                        at: entry.at,
                    },
                );
            }
        }
        *waiting = Some(loaded);
    }
    Some(apply(waiting.as_mut().expect("just loaded")))
}

fn save(waiting: &BTreeMap<String, Waiting>) {
    let Some(store) = current() else { return };
    let kept: Vec<Pending> = waiting
        .iter()
        .map(|(session, waiting)| Pending {
            session: session.clone(),
            agent: waiting.agent.map(|agent| agent.text().to_owned()),
            model_hash: waiting.model_hash.clone(),
            at: waiting.at,
        })
        .collect();
    if kept.is_empty() {
        let _ = store.remove_named("limits.json");
    } else {
        let _ = store.write_named("limits.json", &kept);
    }
}

/// A turn stopped at a usage limit: keep what the next turn you start is compared against.
pub fn limited(session: &str, agent: Option<Agent>, model: &str) {
    let _writing = crate::send::writing();
    if !crate::send::sending() {
        return;
    }
    let model_hash = model_hash(model);
    let _ = with_waiting(|waiting| {
        waiting.insert(
            session.to_owned(),
            Waiting { agent, model_hash, at: crate::send::now_ms() },
        );
        if waiting.len() > 256 {
            waiting.pop_first();
        }
        save(waiting);
    });
}

/// The next turn you started followed the pending limit, if one waited in `session`: which way
/// it followed, and how long after the limit.
pub fn followed(session: &str, agent: Option<Agent>, model: &str) -> Option<(LimitChoice, u64)> {
    let _writing = crate::send::writing();
    if !crate::send::sending() {
        return None;
    }
    let model_hash = model_hash(model);
    let now = crate::send::now_ms();
    with_waiting(|waiting| {
        let stale = waiting.remove(session)?;
        save(waiting);
        let choice = if stale.agent != agent {
            LimitChoice::SwitchedAgent
        } else if stale.model_hash != model_hash {
            LimitChoice::SwitchedModel
        } else {
            LimitChoice::Waited
        };
        Some((choice, now.saturating_sub(stale.at)))
    })
    .flatten()
}

/// Drop the in-memory copy without touching the file; the next call reads the file again.
pub fn reload() {
    if let Ok(mut waiting) = WAITING.lock() {
        *waiting = None;
    }
}

pub(crate) fn forget(store: &Store) -> std::io::Result<()> {
    let removed = store.remove_named("limits.json");
    reload();
    removed
}
