//! A long-lived owner of state (an actor) outlives a panic in one of its steps. The panic is
//! said loudly, after Rust's own report of where it happened; the owner starts again from what
//! it saved; and whoever waited on the lost step is told to try again, never refused for a
//! reason that isn't so.

use std::{
    any::Any,
    future::Future,
    panic::AssertUnwindSafe,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use futures_util::FutureExt as _;

/// What a step's panic said.
#[derive(Debug)]
pub struct Panicked(pub String);

/// Runs one step of `owner`, catching a panic at the step's end.
pub async fn guard<T>(owner: &str, step: impl Future<Output = T>) -> Result<T, Panicked> {
    AssertUnwindSafe(step)
        .catch_unwind()
        .await
        .map_err(|payload| {
            let message = said(payload.as_ref());
            eprintln!(
                "{owner} stopped on an error ({message}). It starts again from what it saved."
            );
            Panicked(message)
        })
}

fn said(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".into())
}

/// How many times an owner has started again. A caller whose answer never came reads it before
/// asking and after: a change means the owner restarted, so the caller may simply try again.
#[derive(Clone, Debug, Default)]
pub struct Restarts(Arc<AtomicU64>);

impl Restarts {
    pub fn count(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    pub fn note(&self) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether the owner restarted since `before`.
    pub fn since(&self, before: u64) -> bool {
        self.count() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_panicking_step_is_caught_and_the_next_one_runs() {
        let restarts = Restarts::default();
        let before = restarts.count();
        let failed = guard("The fixture", async { panic!("broken step") }).await;
        assert_eq!(
            failed.map_err(|panicked| panicked.0).unwrap_err(),
            "broken step"
        );
        restarts.note();
        assert!(restarts.since(before));
        assert_eq!(guard("The fixture", async { 7 }).await.unwrap(), 7);
    }
}
