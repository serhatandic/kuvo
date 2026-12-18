//! The sign-ins under way on this computer: an account's sign-in started and not yet ended, its
//! page open somewhere. Kept in memory only (a sign-in doesn't outlive its box), for what Chief's
//! getting-started checklist shows turning while one is.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

/// How long a sign-in nobody followed to its end still counts as under way.
const LASTS: u64 = 15 * 60 * 1000;

#[derive(Clone)]
pub struct SigningIn {
    /// Each by its account and attempt, until when it counts.
    under_way: Arc<Mutex<BTreeMap<(String, String), u64>>>,
    changes: watch::Sender<u64>,
}

impl Default for SigningIn {
    fn default() -> Self {
        Self { under_way: Arc::default(), changes: watch::channel(0).0 }
    }
}

impl SigningIn {
    /// A sign-in to `integration` started (`attempt`), at `now`.
    pub fn started(&self, integration: &str, attempt: &str, now: u64) {
        self.under_way.lock().unwrap_or_else(|poison| poison.into_inner())
            .insert((integration.to_owned(), attempt.to_owned()), now.saturating_add(LASTS));
        self.changes.send_modify(|count| *count += 1);
    }

    /// That sign-in ended: done, failed, expired or cancelled.
    pub fn ended(&self, integration: &str, attempt: &str) {
        let removed = self.under_way.lock().unwrap_or_else(|poison| poison.into_inner())
            .remove(&(integration.to_owned(), attempt.to_owned()));
        if removed.is_some() {
            self.changes.send_modify(|count| *count += 1);
        }
    }

    /// Until when one is under way, as of `now` (the last to lapse); none while none is.
    pub fn until(&self, now: u64) -> Option<u64> {
        let mut under_way = self.under_way.lock().unwrap_or_else(|poison| poison.into_inner());
        under_way.retain(|_, until| *until > now);
        under_way.values().copied().max()
    }

    /// Told each time one starts or ends.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_counts_until_it_ends_or_lapses() {
        let signing_in = SigningIn::default();
        assert_eq!(signing_in.until(0), None);
        signing_in.started("claude-code", "att_1", 1_000);
        signing_in.started("codex", "att_2", 2_000);
        assert_eq!(signing_in.until(3_000), Some(2_000 + LASTS));
        signing_in.ended("codex", "att_2");
        assert_eq!(signing_in.until(3_000), Some(1_000 + LASTS));
        // (One nobody followed to its end lapses.)
        assert_eq!(signing_in.until(1_000 + LASTS), None);
    }
}
