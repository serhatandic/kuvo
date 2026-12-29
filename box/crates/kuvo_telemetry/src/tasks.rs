//! An agent handing a task to another agent: its start is kept until its end, across restarts,
//! keyed by the child conversation so a resumed turn closes the same task.

use std::{collections::BTreeMap, sync::Mutex};

use serde::{Deserialize, Serialize};

use crate::{
    catalog::{Agent, AgentTaskFinished, AgentTaskStarted, TaskStatus},
    store::Store,
    values::{Ms, Word as _},
};

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    key: String,
    agent: Option<String>,
    at: u64,
}

static WAITING: Mutex<Option<BTreeMap<String, (Option<Agent>, u64)>>> = Mutex::new(None);

fn current() -> Option<&'static Store> {
    let analytics = crate::send::current()?;
    analytics.status().sending.then(|| analytics.store())
}

fn with_waiting<T>(apply: impl FnOnce(&mut BTreeMap<String, (Option<Agent>, u64)>) -> T) -> Option<T> {
    let mut waiting = WAITING.lock().ok()?;
    if waiting.is_none() {
        let mut loaded = BTreeMap::new();
        if let Some(store) = current()
            && let Some(kept) = store.read_named::<Vec<Pending>>("tasks.json")
        {
            for entry in kept {
                let agent: Option<Agent> = entry.agent.as_deref().and_then(|name| name.parse().ok());
                loaded.insert(entry.key, (agent, entry.at));
            }
        }
        *waiting = Some(loaded);
    }
    Some(apply(waiting.as_mut().expect("just loaded")))
}

fn save(waiting: &BTreeMap<String, (Option<Agent>, u64)>) {
    let Some(store) = current() else { return };
    let kept: Vec<Pending> = waiting
        .iter()
        .map(|(key, (agent, at))| Pending {
            key: key.clone(),
            agent: agent.map(|agent| agent.text().to_owned()),
            at: *at,
        })
        .collect();
    if kept.is_empty() {
        let _ = store.remove_named("tasks.json");
    } else {
        let _ = store.write_named("tasks.json", &kept);
    }
}

/// A subagent task began in child `key`. A resumed turn for the same child doesn't count again.
pub fn started(key: &str, agent: Option<Agent>) {
    let _writing = crate::send::writing();
    if !crate::send::sending() {
        return;
    }
    let fresh = with_waiting(|waiting| {
        if waiting.contains_key(key) {
            return false;
        }
        waiting.insert(key.to_owned(), (agent, crate::send::now_ms()));
        if waiting.len() > 256 {
            waiting.pop_first();
        }
        save(waiting);
        true
    })
    .unwrap_or(false);
    if fresh {
        crate::record(AgentTaskStarted { agent });
    }
}

/// The task in child `key` ended: its duration is since the recorded start when it is known.
pub fn finished(key: &str, agent: Option<Agent>, status: TaskStatus, fallback_duration_ms: u64) {
    let _writing = crate::send::writing();
    if !crate::send::sending() {
        return;
    }
    let recorded = with_waiting(|waiting| {
        let removed = waiting.remove(key);
        if removed.is_some() {
            save(waiting);
        }
        removed
    })
    .flatten();
    let duration_ms = recorded
        .map(|(_, at)| crate::send::now_ms().saturating_sub(at))
        .unwrap_or(fallback_duration_ms);
    crate::record(AgentTaskFinished {
        agent: recorded.and_then(|(recorded, _)| recorded).or(agent),
        status: Some(status),
        duration_ms: Ms::new(duration_ms),
    });
}

pub(crate) fn forget(store: &Store) -> std::io::Result<()> {
    let removed = store.remove_named("tasks.json");
    if let Ok(mut waiting) = WAITING.lock() {
        *waiting = None;
    }
    removed
}
