//! A bot's wake-up or watch is delivered by one part of the box and run by another: this keeps,
//! for the run's conversation, which kind of routine started it, until its turn ends.

use std::{collections::BTreeMap, sync::Mutex, time::Instant};

use crate::{
    catalog::{RoutineFinished, RoutineKind, RoutineStarted, RoutineStatus},
    values::Ms,
};

static WAITING: Mutex<BTreeMap<String, (RoutineKind, Instant)>> = Mutex::new(BTreeMap::new());

/// A routine went to `session`, `late_ms` after its time.
pub fn started(session: &str, kind: RoutineKind, late_ms: Option<u64>) {
    crate::record(RoutineStarted { kind: Some(kind), late_ms: late_ms.and_then(Ms::new) });
    if let Ok(mut waiting) = WAITING.lock() {
        waiting.insert(session.to_owned(), (kind, Instant::now()));
        if waiting.len() > 256 {
            waiting.pop_first();
        }
    }
}

/// A routine couldn't be delivered.
pub fn undelivered(kind: RoutineKind) {
    crate::classify::failed(crate::catalog::Operation::RoutineStart, crate::catalog::Code::Unavailable);
    crate::record(RoutineFinished { kind: Some(kind), status: Some(RoutineStatus::Failed), duration_ms: None });
}

/// The turn a routine started in `session` ended.
pub fn ended(session: &str, completed: bool) {
    let Some((kind, at)) = WAITING.lock().ok().and_then(|mut waiting| waiting.remove(session)) else {
        return;
    };
    crate::record(RoutineFinished {
        kind: Some(kind),
        status: Some(if completed { RoutineStatus::Completed } else { RoutineStatus::Failed }),
        duration_ms: Ms::new(at.elapsed().as_millis() as u64),
    });
}
