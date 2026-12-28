//! Order the queue and transcript readings used to draw a conversation. These
//! marks live in one reader process only. They are never saved or sent.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

/// Taken before starting a page read, or when the queue is received. A page
/// already on its way cannot confirm an absence, nor can a live event on it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Reading(u64);

impl Reading {
    pub fn start() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Default)]
pub struct Waiting {
    // Only IDs still drawn, until listed again, read in the transcript or
    // confirmed gone. An outbox-only reading can't make anything disappear.
    missing: HashMap<String, Reading>,
    // A take-back can reach its caller before the queue catches up.
    removed: HashSet<String>,
}

impl Waiting {
    /// One newest-page read after this mark covers every unresolved omission.
    /// Repeating a list doesn't move the mark. A receipt or a relisting clears it.
    pub fn unconfirmed(&self) -> Option<Reading> {
        self.missing.values().copied().max()
    }

    pub fn removed(&mut self, id: &str) {
        self.missing.remove(id);
        self.removed.insert(id.to_owned());
    }

    /// Keep a message at its previous position until its destination is known.
    /// The first complete reading that omits it is the one the page must follow.
    pub fn reconcile<T: Clone>(
        &mut self,
        previous: &[T],
        rows: &mut Vec<T>,
        id: fn(&T) -> &str,
        complete: Option<Reading>,
    ) {
        if complete.is_some() {
            let listed: HashSet<_> = rows.iter().map(id).collect();
            self.removed.retain(|key| listed.contains(key.as_str()));
        }
        rows.retain(|row| !self.removed.contains(id(row)));
        let listed: HashSet<_> = rows.iter().map(|row| id(row).to_owned()).collect();
        if complete.is_some() {
            self.missing.retain(|key, _| !listed.contains(key));
        }
        for (index, item) in previous.iter().enumerate() {
            let key = id(item);
            if listed.contains(key) || self.removed.contains(key) {
                continue;
            }
            if let Some(read) = complete {
                self.missing.entry(key.to_owned()).or_insert(read);
            }
            rows.insert(index.min(rows.len()), item.clone());
        }
    }

    /// A positive receipt wins in either order. Only absence from both a
    /// complete list and a subsequent page can confirm a remote take-back.
    pub fn transcript(&mut self, read: Option<Reading>, received: &HashSet<String>) -> Vec<String> {
        let mut gone = Vec::new();
        self.missing.retain(|key, since| {
            if received.contains(key) {
                return false;
            }
            if read.is_some_and(|read| read > *since) {
                gone.push(key.clone());
                return false;
            }
            true
        });
        self.removed.extend(gone.iter().cloned());
        gone
    }
}
