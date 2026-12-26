//! What a computer that keeps a copy of the main computer's list and that main share, whatever the
//! list is of: what changed in a record (`patch`), the whole list in pages, when to ask and send
//! again, and mail that goes in the order it's posted (`outbox`). What a row is, who may write it and
//! what a copy is worth are the list's own.

mod outbox;
pub mod patch;

pub use outbox::{Outbox, Post, Whole};

use crate::directory::ComputerKey;
use std::{
    collections::BTreeMap,
    io,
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
/// The whole list posted to a member that asked from `from`.
pub struct Offer {
    from: String,
    at: (u64, u64),
    posted: Instant,
    /// When its last page went.
    sent: Arc<OnceLock<Instant>>,
}

impl Offer {
    /// The offer, and what's to be set once its last page has gone.
    pub fn new(from: &str, at: (u64, u64)) -> (Self, Arc<OnceLock<Instant>>) {
        let sent = Arc::new(OnceLock::new());
        (Self { from: from.into(), at, posted: Instant::now(), sent: sent.clone() }, sent)
    }

    /// Its pages are still being sent.
    pub fn sending(&self) -> bool {
        self.sent.get().is_none() && self.posted.elapsed() < OFFER_LOST
    }

    /// An ask from the same place is answered by it: still being sent, or sent a moment ago.
    pub fn answers(&self, from: &str, at: (u64, u64)) -> bool {
        self.from == from && self.at == at && (self.sending() || self.sent.get().is_some_and(|sent| sent.elapsed() < OFFER_AGAIN))
    }

    /// The member asks from another place than this was for, and the list is still the same: what
    /// was sent moved it there.
    pub fn arrived(&self, from: &str, at: (u64, u64)) -> bool {
        self.at == at && self.from != from
    }
}

// A whole list can span many normal mail frames. Bound both tiny pages and large ones,
// including the allocations for rows that are nearly empty on the wire.
const MAX_PAGES: usize = 128;
const MAX_LIST_BYTES: usize = 128 << 20;

pub trait PageRow {
    fn bytes(&self) -> usize;
}

impl PageRow for kuvo_store::vault_list::Row {
    fn bytes(&self) -> usize { self.id.len() + self.json.len() }
}

/// The pages of a whole list as they come in.
pub struct Pages<R> {
    of: usize,
    at: (u64, u64),
    got: BTreeMap<usize, (usize, Vec<R>)>,
    bytes: usize,
    refused: Option<(u64, u64)>,
}

impl<R> Default for Pages<R> {
    fn default() -> Self {
        Self { of: 0, at: (0, 0), got: BTreeMap::new(), bytes: 0, refused: None }
    }
}

impl<R: PageRow> Pages<R> {
    pub fn refused(&self, at: (u64, u64)) -> bool {
        self.refused == Some(at)
    }

    /// Report the limit once per position. A different list already arriving can still finish.
    fn refuse(&mut self, at: (u64, u64)) -> io::Error {
        if self.at == at { *self = Self::default(); }
        self.refused = Some(at);
        io::Error::new(io::ErrorKind::InvalidData,
            "This computer can’t take a list over 128 pages or 128 MiB. Shorten the list on the main computer to sync it again.")
    }

    /// Adds a page of `at`; all of them, once each is in.
    pub fn add(&mut self, at: (u64, u64), page: usize, of: usize, rows: Vec<R>) -> io::Result<Option<Vec<R>>> {
        if self.refused(at) { return Ok(None); }
        if of > MAX_PAGES { return Err(self.refuse(at)); }
        if page >= of { return Ok(None); }
        let size = rows.iter().try_fold(std::mem::size_of_val(rows.as_slice()), |sum, row| {
            sum.checked_add(row.bytes()).filter(|n| *n <= MAX_LIST_BYTES)
        }).ok_or_else(|| self.refuse(at))?;
        if self.at != at || self.of != of {
            *self = Pages { of, at, ..Self::default() };
        }
        let old = self.got.get(&page).map_or(0, |(bytes, _)| *bytes);
        let total = self.bytes - old + size;
        if total > MAX_LIST_BYTES {
            return Err(self.refuse(at));
        }
        self.bytes = total;
        self.got.insert(page, (size, rows));
        Ok((self.got.len() == of).then(|| {
            std::mem::take(self).got.into_values().flat_map(|(_, rows)| rows).collect()
        }))
    }
}

/// When a member asks its main for what it lacks: once on each connection, since it can't know what
/// it missed, and again until that's answered.
#[derive(Default)]
pub struct Asking {
    /// The main it asked on this connection.
    contacted: Option<ComputerKey>,
    /// When, while that's still to be answered.
    asked: Option<Instant>,
}

impl Asking {
    /// The main is out of reach.
    pub fn gone(&mut self) {
        *self = Self::default();
    }

    /// It has what it asked for, or the main said it lacks nothing.
    pub fn answered(&mut self, main: ComputerKey) {
        // An unsolicited announcement can arrive before the first request
        // on this connection, or from the previous main after a handover.
        if self.contacted == Some(main) { self.asked = None; }
    }

    /// A part of a long answer came in.
    pub fn arriving(&mut self, now: Instant) {
        if self.asked.is_some() { self.asked = Some(now); }
    }

    /// Whether to ask `main` now that something is missing. Not while an ask is still to be answered.
    pub fn asks(&mut self, main: ComputerKey, now: Instant) -> bool {
        if self.contacted == Some(main) && self.asked.is_some_and(|asked| now.duration_since(asked) < ASKING_AGAIN) {
            return false;
        }
        *self = Self { contacted: Some(main), asked: Some(now) };
        true
    }

    /// How long until `main` is to be asked with nothing else said: it wasn't on this connection yet,
    /// or didn't answer.
    pub fn due(&self, main: ComputerKey, now: Instant) -> Option<Duration> {
        if self.contacted != Some(main) { return Some(Duration::ZERO); }
        self.asked.map(|asked| ASKING_AGAIN.saturating_sub(now.duration_since(asked)))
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

    #[test]
    fn an_unsolicited_check_cannot_cancel_the_first_ask_after_restart() {
        let mut member = Asking::default();
        let main = [1; 32];
        member.answered(main);
        assert_eq!(member.due(main, Instant::now()), Some(Duration::ZERO));
        let next = [2; 32];
        assert!(member.asks(next, Instant::now()));
        member.answered(main);
        assert!(member.due(next, Instant::now()).is_some_and(|delay| !delay.is_zero()));
    }

    #[test]
    fn a_member_asks_once_on_each_connection_and_again_until_its_answered() {
        let (main, next) = ([1; 32], [2; 32]);
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut member = Asking::default();
        assert_eq!(member.due(main, start), Some(Duration::ZERO));
        assert!(member.asks(main, start), "as it connects");
        assert!(!member.asks(main, after(4)));
        assert_eq!(member.due(main, after(4)), Some(Duration::from_secs(6)));
        member.arriving(after(8));
        assert_eq!(member.due(main, after(10)), Some(Duration::from_secs(8)), "a long answer is on its way");
        assert!(member.asks(main, after(18)));
        member.answered(main);
        assert_eq!(member.due(main, after(19)), None);
        assert!(member.asks(main, after(20)), "it missed something later");
        assert_eq!(member.due(next, after(21)), Some(Duration::ZERO), "another computer is the main");
        member.gone();
        assert_eq!(member.due(main, after(22)), Some(Duration::ZERO));
    }

    #[test]
    fn a_fresh_offer_can_answer_the_same_member_after_a_change() {
        let (offer, _) = Offer::new("base", (2, 7));
        assert!(offer.answers("base", (2, 7)));
        assert!(!offer.answers("base", (2, 8)));
        assert!(!offer.arrived("base", (2, 7)) && offer.arrived("after", (2, 7)) && !offer.arrived("after", (2, 8)));
    }

    impl PageRow for &str {
        fn bytes(&self) -> usize { self.len() }
    }

    impl PageRow for usize {
        fn bytes(&self) -> usize { *self }
    }

    #[test]
    fn a_large_list_counts_each_page_once_and_releases_an_incomplete_copy() {
        let mut pages = Pages::default();
        let large = MAX_LIST_BYTES / 2;
        assert_eq!(pages.add((1, 1), 0, 2, vec![large]).unwrap(), None);
        assert!(pages.add((1, 1), 1, 2, vec![large]).is_err());
        assert!(pages.got.is_empty());
        assert_eq!(pages.add((1, 1), 0, 2, vec![large]).unwrap(), None);
        assert_eq!(pages.add((1, 1), 0, 2, vec![large]).unwrap(), None);
        assert_eq!(pages.add((1, 1), 1, 2, vec![1]).unwrap(), None);
        assert_eq!(pages.add((1, 2), 0, 2, vec![large]).unwrap(), None);
        assert_eq!(pages.add((1, 2), 1, 2, vec![1]).unwrap(), Some(vec![large, 1]));
        assert!(pages.add((1, 3), 0, 1, vec![usize::MAX]).is_err());
    }

    #[test]
    fn an_unreasonable_page_count_cannot_displace_an_arriving_list() {
        let mut pages = Pages::default();
        assert_eq!(pages.add((1, 4), 0, 2, vec!["first"]).unwrap(), None);
        assert!(pages.add((1, 5), 0, usize::MAX, vec!["other"]).is_err());
        assert_eq!(pages.add((1, 5), 1, usize::MAX, vec!["other"]).unwrap(), None);
        assert_eq!(pages.add((1, 4), 1, 2, vec!["last"]).unwrap(), Some(vec!["first", "last"]));
    }

    #[test]
    fn a_whole_list_is_taken_once_every_page_of_one_position_is_in() {
        let mut pages = Pages::default();
        assert!(pages.add((1, 4), 1, 2, vec!["b"]).unwrap().is_none(), "half of it");
        // (A page of another position starts again: what was in is of an older whole.)
        assert!(pages.add((1, 5), 0, 2, vec!["a"]).unwrap().is_none());
        assert!(pages.add((1, 5), 0, 2, vec!["a"]).unwrap().is_none(), "the same page twice is one");
        let whole = pages.add((1, 5), 1, 2, vec!["c"]).unwrap().expect("every page in");
        assert_eq!(whole, ["a", "c"]);
        assert!(pages.add((1, 5), 7, 2, vec!["d"]).unwrap().is_none(), "a page past the last isn't taken");
    }
}
