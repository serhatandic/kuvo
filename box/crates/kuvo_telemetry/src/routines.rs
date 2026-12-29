//! A bot's wake-up or watch is delivered by one part of the box and run by another: this keeps,
//! for the run's conversation, which kind of routine started it, until its turn ends.

use std::{
    collections::BTreeMap,
    sync::Mutex,
};

use serde::{Deserialize, Serialize};

use crate::{
    catalog::{RoutineFinished, RoutineKind, RoutineStarted, RoutineStatus},
    store::Store,
    values::{Ms, Word as _},
};

#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    session: String,
    kind: String,
    at: u64,
}

/// `None`: not read from disk yet this run.
static WAITING: Mutex<Option<BTreeMap<String, (RoutineKind, u64)>>> = Mutex::new(None);

fn current() -> Option<&'static Store> {
    let analytics = crate::send::current()?;
    analytics.status().sending.then(|| analytics.store())
}

fn with_waiting<T>(apply: impl FnOnce(&mut BTreeMap<String, (RoutineKind, u64)>) -> T) -> Option<T> {
    let mut waiting = WAITING.lock().ok()?;
    if waiting.is_none() {
        let mut loaded = BTreeMap::new();
        if let Some(store) = current()
            && let Some(kept) = store.read_named::<Vec<Pending>>("routines.json")
        {
            for entry in kept {
                let Ok(kind) = entry.kind.parse::<RoutineKind>() else { continue };
                loaded.insert(entry.session, (kind, entry.at));
            }
        }
        *waiting = Some(loaded);
    }
    Some(apply(waiting.as_mut().expect("just loaded")))
}

fn save(waiting: &BTreeMap<String, (RoutineKind, u64)>) {
    let Some(store) = current() else { return };
    let kept: Vec<Pending> = waiting
        .iter()
        .map(|(session, (kind, at))| Pending { session: session.clone(), kind: kind.text().to_owned(), at: *at })
        .collect();
    if kept.is_empty() {
        let _ = store.remove_named("routines.json");
    } else {
        let _ = store.write_named("routines.json", &kept);
    }
}

/// A routine went to `session`, `late_ms` after its time.
pub fn started(session: &str, kind: RoutineKind, late_ms: Option<u64>) {
    let _writing = crate::send::writing();
    if !crate::send::sending() {
        return;
    }
    crate::record(RoutineStarted { kind: Some(kind), late_ms: late_ms.and_then(Ms::new) });
    let _ = with_waiting(|waiting| {
        waiting.insert(session.to_owned(), (kind, crate::send::now_ms()));
        if waiting.len() > 256 {
            waiting.pop_first();
        }
        save(waiting);
    });
}

/// A routine couldn't be delivered.
pub fn undelivered(kind: RoutineKind) {
    crate::classify::failed(crate::catalog::Operation::RoutineStart, crate::catalog::Code::Unavailable);
    crate::record(RoutineFinished { kind: Some(kind), status: Some(RoutineStatus::Failed), duration_ms: None });
}

/// The turn a routine started in `session` ended.
pub fn ended(session: &str, completed: bool) {
    let _writing = crate::send::writing();
    if !crate::send::sending() {
        return;
    }
    let Some(finished) = with_waiting(|waiting| {
        let removed = waiting.remove(session);
        if removed.is_some() {
            save(waiting);
        }
        removed
    }) else {
        return;
    };
    let Some((kind, at)) = finished else { return };
    crate::record(RoutineFinished {
        kind: Some(kind),
        status: Some(if completed { RoutineStatus::Completed } else { RoutineStatus::Failed }),
        duration_ms: Ms::new(crate::send::now_ms().saturating_sub(at)),
    });
}

pub(crate) fn forget(store: &Store) -> std::io::Result<()> {
    let removed = store.remove_named("routines.json");
    if let Ok(mut waiting) = WAITING.lock() {
        *waiting = None;
    }
    removed
}
