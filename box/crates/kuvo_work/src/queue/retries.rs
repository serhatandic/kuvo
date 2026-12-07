//! A periodic Work Queue round that finds the queue busy tries again every few seconds. Each try
//! used to log a line: a long lock hold (the one-time switch to per-item files) left forty of
//! them (#5580). Now the first busy try in a row is logged, the rest are counted, and one line
//! says when the queue was free again; a streak past ten minutes is logged once more, as a lock
//! that may be stuck.

use super::store::Error;

/// A streak this long is worth a second line: the lock may be stuck.
const LONG: i64 = 10 * 60 * 1000;

/// The busy streak of one round, and the lines it logs (`what` names the round).
pub(super) struct Retries {
    what: &'static str,
    streak: Option<Streak>,
}

struct Streak {
    since: i64,
    tries: u64,
    warned: bool,
}

/// What only waits for the queue's writer: tried again, it goes through.
pub(super) fn busy(error: &Error) -> bool {
    matches!(error, Error::Busy | Error::Transition)
}

impl Retries {
    pub(super) const fn new(what: &'static str) -> Self {
        Self { what, streak: None }
    }

    /// A round failed at `now` (milliseconds): the line to log, if any.
    pub(super) fn failed(&mut self, error: &Error, now: i64) -> Option<String> {
        if !busy(error) {
            return Some(format!("{}: {error}", self.what));
        }
        let Some(streak) = self.streak.as_mut() else {
            self.streak = Some(Streak { since: now, tries: 1, warned: false });
            return Some(format!("{}: {error} (Trying again quietly till it's free.)", self.what));
        };
        streak.tries += 1;
        if streak.warned || now.saturating_sub(streak.since) < LONG {
            return None;
        }
        streak.warned = true;
        Some(format!(
            "{}: still busy after {} tries over {} min; something may be holding the Work Queue.",
            self.what,
            streak.tries,
            now.saturating_sub(streak.since) / 60_000,
        ))
    }

    /// A round ended at `now` without finding the queue busy: the streak it ends, if any.
    pub(super) fn succeeded(&mut self, now: i64) -> Option<String> {
        let streak = self.streak.take()?;
        Some(format!(
            "{}: no longer busy after {} {} over {} s.",
            self.what,
            streak.tries,
            if streak.tries == 1 { "try" } else { "tries" },
            u64::try_from(now.saturating_sub(streak.since)).unwrap_or(0).div_ceil(1000),
        ))
    }

    /// Log what `failed` or `succeeded` gave.
    pub(super) fn log(line: Option<String>) {
        if let Some(line) = line {
            eprintln!("{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::{items, store::Store};
    use std::time::Duration;

    /// The queue's writer lock held by another program (this one's own writers take their turn).
    fn held_elsewhere(queue: &Store) -> kuvo_store::locks::OwnedLock {
        // (A queue made here first, as one another program then holds.)
        drop(items::lock_queue_wait(queue, Duration::ZERO).unwrap());
        kuvo_store::locks::OwnedLock::acquire(&queue.root.join(".lock"), Duration::ZERO).unwrap()
    }

    /// A real "busy": the queue's writer lock held by another, tried with no wait.
    fn busy_error(queue: &Store) -> Error {
        items::lock_queue_wait(queue, Duration::ZERO).err().expect("the queue is held")
    }

    #[test]
    fn a_streak_of_busy_rounds_logs_one_line_then_one_summary() {
        let home = tempfile::tempdir().unwrap();
        let queue = Store::new(home.path());
        let held = held_elsewhere(&queue);
        let mut copies = Retries::new("Work Queue copies");
        let mut lines = Vec::new();
        // Forty rounds five seconds apart, as on the computer that logged each one.
        for round in 0..40 {
            lines.extend(copies.failed(&busy_error(&queue), 1_000 + round * 5_000));
        }
        drop(held);
        drop(items::lock_queue_wait(&queue, Duration::ZERO).unwrap());
        lines.extend(copies.succeeded(1_000 + 40 * 5_000));
        assert_eq!(lines, [
            "Work Queue copies: The Work Queue is busy. Try again in a moment. (Trying again quietly till it's free.)",
            "Work Queue copies: no longer busy after 40 tries over 200 s.",
        ]);
        // A round that goes through with no streak, and a new streak, each start afresh.
        assert_eq!(copies.succeeded(300_000), None);
        assert!(copies.failed(&Error::Transition, 301_000).is_some());
        assert_eq!(copies.succeeded(302_000).as_deref(), Some("Work Queue copies: no longer busy after 1 try over 1 s."));
    }

    #[tokio::test]
    async fn a_round_finds_a_held_queue_busy_and_any_other_fault_as_itself() {
        let home = tempfile::tempdir().unwrap();
        let queue = Store::new(home.path());
        let held = held_elsewhere(&queue);
        let error = items::lock_for_round(queue.clone()).await.err().expect("the queue is held");
        assert!(busy(&error), "{error}");
        drop(held);
        // A queue a newer Kuvo Code wrote is no busy lock: its error is logged each time.
        kuvo_store::files::write_atomic(&queue.root.join("model.json"), br#"{"formatVersion":99,"model":9}"#).unwrap();
        let error = items::lock_for_round(queue).await.err().expect("a newer queue");
        assert!(!busy(&error), "{error}");
    }

    #[test]
    fn a_long_streak_is_logged_once_more_as_maybe_stuck() {
        let mut exchange = Retries::new("Work Queue exchange");
        let mut lines = Vec::new();
        // Two hours of tries two seconds apart.
        for round in 0..3_600 {
            lines.extend(exchange.failed(&Error::Busy, round * 2_000));
        }
        lines.extend(exchange.succeeded(3_600 * 2_000));
        assert_eq!(lines, [
            "Work Queue exchange: The Work Queue is busy. Try again in a moment. (Trying again quietly till it's free.)",
            "Work Queue exchange: still busy after 301 tries over 10 min; something may be holding the Work Queue.",
            "Work Queue exchange: no longer busy after 3600 tries over 7200 s.",
        ]);
    }

    #[test]
    fn other_failures_are_each_logged_and_leave_the_streak_alone() {
        let mut copies = Retries::new("Work Queue copies");
        assert!(copies.failed(&Error::Busy, 0).is_some());
        let other = Error::Migration("A file can't be read.".into());
        assert_eq!(copies.failed(&other, 5_000).as_deref(), Some("Work Queue copies: A file can't be read."));
        assert_eq!(copies.failed(&other, 10_000).as_deref(), Some("Work Queue copies: A file can't be read."));
        assert_eq!(copies.failed(&Error::Busy, 15_000), None);
        assert_eq!(copies.succeeded(20_000).as_deref(), Some("Work Queue copies: no longer busy after 2 tries over 20 s."));
    }
}
