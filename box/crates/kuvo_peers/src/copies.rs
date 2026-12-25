//! What a computer that keeps a copy of the main computer's list and that main share, whatever the
//! list is of: the changes the main still has, the whole list in pages, when to ask and send again,
//! and mail that goes in the order it's posted (`outbox`). A place in the list is the main's term
//! and its count of changes in it. What a row is, who may write it and what a copy is worth are the
//! list's own.

mod outbox;

pub use outbox::{Outbox, Post, Whole};

use crate::directory::ComputerKey;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::time::Instant;

/// How long a member waits for an answer before asking the main again.
pub const ASKING_AGAIN: Duration = Duration::from_secs(10);
/// A large list may still be arriving when a member repeats its ask.
/// Do not send another whole one for the same base until this long after the last went.
const OFFER_AGAIN: Duration = Duration::from_secs(30);
/// A whole list still not sent after this long is taken as lost (its sending stopped).
const OFFER_LOST: Duration = Duration::from_secs(600);
/// A page of a whole list, in mail.
pub const PAGE_BYTES: usize = 2_500_000;
/// Changes the main keeps to send a member that missed a few.
const HISTORY: usize = 200;

/// A change, from `base` to `seq`.
#[derive(Clone)]
pub struct Delta<R> {
    pub seq: u64,
    pub base: u64,
    pub rows: Vec<R>,
    pub gone: Vec<String>,
}

/// The main's last changes, oldest first.
pub struct History<R>(VecDeque<Delta<R>>);

impl<R> Default for History<R> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<R> History<R> {
    pub fn push(&mut self, delta: Delta<R>) {
        self.0.push_back(delta);
        while self.0.len() > HISTORY {
            self.0.pop_front();
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The changes a copy at `seq` lacks, where all of them are still here.
    pub fn since(&self, seq: u64) -> Option<impl Iterator<Item = &Delta<R>>> {
        let first = self.0.iter().position(|delta| delta.base == seq)?;
        Some(self.0.iter().skip(first))
    }
}

/// The whole list posted to a member that asked from `base`.
pub struct Offer {
    base: (u64, u64),
    /// Where the list it was posted stands.
    pub whole: (u64, u64),
    posted: Instant,
    /// When its last page went.
    sent: Arc<OnceLock<Instant>>,
}

impl Offer {
    /// The offer, and what's to be set once its last page has gone.
    pub fn new(base: (u64, u64), whole: (u64, u64)) -> (Self, Arc<OnceLock<Instant>>) {
        let sent = Arc::new(OnceLock::new());
        (Self { base, whole, posted: Instant::now(), sent: sent.clone() }, sent)
    }

    /// Its pages are still being sent.
    pub fn sending(&self) -> bool {
        self.sent.get().is_none() && self.posted.elapsed() < OFFER_LOST
    }

    /// An ask from the same place is answered by it: still being sent, or sent a moment ago.
    pub fn answers(&self, base: (u64, u64)) -> bool {
        self.base == base && (self.sending() || self.sent.get().is_some_and(|sent| sent.elapsed() < OFFER_AGAIN))
    }
}

/// The pages of a whole list as they come in.
pub struct Pages<R> {
    of: usize,
    at: (u64, u64),
    got: BTreeMap<usize, Vec<R>>,
}

impl<R> Default for Pages<R> {
    fn default() -> Self {
        Self { of: 0, at: (0, 0), got: BTreeMap::new() }
    }
}

impl<R> Pages<R> {
    /// Adds a page of `at`; all of them, once each is in.
    pub fn add(&mut self, at: (u64, u64), page: usize, of: usize, rows: Vec<R>) -> Option<Vec<R>> {
        if page >= of {
            return None;
        }
        if self.at != at || self.of != of {
            *self = Pages { of, at, got: BTreeMap::new() };
        }
        self.got.insert(page, rows);
        (self.got.len() == of).then(|| std::mem::take(&mut self.got).into_values().flatten().collect())
    }
}

/// When a member asks its main for what it lacks.
#[derive(Default)]
pub struct Asking {
    /// The main we've checked our position with on this connection.
    contacted: Option<ComputerKey>,
    asked: Option<Instant>,
    /// Where the main said it is while an ask was still to be answered. That ask was from before it
    /// moved on, and may bring nothing: where the copy isn't there once the ask's while is over, it
    /// asks again, rather than when the main next says where it is.
    told: Option<(u64, u64)>,
}

impl Asking {
    /// Whether it asked `main` on this connection.
    pub fn with(&self, main: &ComputerKey) -> bool {
        self.contacted.as_ref() == Some(main)
    }

    /// The main is out of reach.
    pub fn gone(&mut self) {
        (self.contacted, self.asked) = (None, None);
    }

    /// The whole list came in.
    pub fn answered(&mut self) {
        self.asked = None;
    }

    /// Whether to ask `main` now, having heard it's at `told`. Not while an ask is still to be
    /// answered: `again` says when.
    pub fn asks(&mut self, main: ComputerKey, told: Option<(u64, u64)>, now: Instant) -> bool {
        if self.contacted == Some(main) && self.asked.is_some_and(|asked| now.duration_since(asked) < ASKING_AGAIN) {
            self.told = self.told.max(told);
            return false;
        }
        (self.contacted, self.asked, self.told) = (Some(main), Some(now), None);
        true
    }

    /// How long until a copy at `at` asks for what it was told of and hasn't got yet.
    pub fn again(&self, at: (u64, u64), now: Instant) -> Option<Duration> {
        self.told.filter(|told| at < *told)?;
        Some(self.asked.map_or(Duration::ZERO, |asked| ASKING_AGAIN.saturating_sub(now.duration_since(asked))))
    }
}

/// Where each page ends (one past its last row), for rows of these sizes: as many as fit in
/// `bytes`, and at least one a page. No rows: one empty page.
pub fn page_ends(sizes: impl IntoIterator<Item = usize>, bytes: usize) -> Vec<usize> {
    let (mut ends, mut size, mut count, mut total) = (Vec::new(), 0, 0, 0);
    for len in sizes {
        let len = len + 32;
        if size + len > bytes && count > 0 {
            ends.push(total);
            (size, count) = (0, 0);
        }
        size += len;
        count += 1;
        total += 1;
    }
    ends.push(total);
    ends
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The main moves on just after a member asked it: what it says then isn't lost, though that ask
    /// is still to be answered.
    #[test]
    fn a_member_told_of_more_while_it_waits_for_an_answer_asks_again() {
        let main = [1; 32];
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut member = Asking::default();
        assert!(member.asks(main, None, start), "as it connects");
        assert_eq!(member.again((3, 7), after(1)), None, "told of nothing more");
        assert!(!member.asks(main, Some((3, 9)), after(2)));
        assert!(!member.asks(main, Some((3, 8)), after(3)));
        // Where it has that by then, there's nothing to ask.
        assert_eq!(member.again((3, 9), after(4)), None);
        assert_eq!(member.again((3, 8), after(4)), Some(Duration::from_secs(6)));
        assert_eq!(member.again((3, 8), after(10)), Some(Duration::ZERO));
        assert!(member.asks(main, None, after(10)));
        assert_eq!(member.again((3, 8), after(11)), None, "asked once for what it was told");
    }

    /// A copy that isn't at the start of one of the changes kept gets the whole list.
    #[test]
    fn the_changes_a_copy_lacks_are_all_there_or_none_are_given() {
        let mut history = History::default();
        for seq in 1..=HISTORY as u64 + 5 {
            history.push(Delta { seq, base: seq - 1, rows: vec![seq], gone: Vec::new() });
        }
        let last = HISTORY as u64 + 5;
        let since = |history: &History<u64>, seq| history.since(seq).map(|deltas| deltas.map(|delta| delta.seq).collect::<Vec<_>>());
        assert_eq!(since(&history, last - 2), Some(vec![last - 1, last]));
        assert_eq!(since(&history, 5).map(|all| all.len()), Some(HISTORY));
        assert_eq!(since(&history, 4), None, "the first it lacks is no longer kept");
        assert_eq!(since(&history, last), None);
        history.clear();
        assert_eq!(since(&history, last - 1), None);
    }

    #[test]
    fn a_whole_list_is_taken_once_every_page_of_one_position_is_in() {
        let mut pages = Pages::default();
        assert!(pages.add((1, 4), 1, 2, vec!["b"]).is_none(), "half of it");
        // (A page of another position starts again: what was in is of an older whole.)
        assert!(pages.add((1, 5), 0, 2, vec!["a"]).is_none());
        assert!(pages.add((1, 5), 0, 2, vec!["a"]).is_none(), "the same page twice is one");
        let whole = pages.add((1, 5), 1, 2, vec!["c"]).expect("every page in");
        assert_eq!(whole, ["a", "c"]);
        assert!(pages.add((1, 5), 7, 2, vec!["d"]).is_none(), "a page past the last isn't taken");
    }
}
