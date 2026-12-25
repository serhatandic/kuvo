//! What OpenCode asks, answered once each. An ask can be heard several times: as its event comes,
//! as OpenCode's open asks are read again after a gap in its events, and in the events kept of a
//! run of its own that a later turn follows. It waits with no time limit for an answer, so none
//! may be lost either.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use reqwest::Method;
use serde_json::Value;
use tokio::time::Instant;

use super::server::Caller;

/// The answered asks remembered, so one heard again isn't asked again.
const SETTLED: usize = 512;
/// How soon a turn that waits looks at what's asked, and again where that couldn't be read.
const SOON: Duration = Duration::from_secs(1);
/// How often it looks while it goes on waiting.
const AGAIN: Duration = Duration::from_secs(60);
/// The longest pause before an answer is sent again.
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// One conversation's asks, shared by its turns.
#[derive(Clone, Default)]
pub(super) struct Ledger(Arc<Mutex<Book>>);

#[derive(Default)]
struct Book {
    held: HashSet<String>,
    settled: VecDeque<String>,
}

impl Ledger {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The ask is the caller's to answer, unless someone holds it or it has its answer.
    fn claim(&self, id: &str) -> Option<Claim> {
        let mut book = self.book();
        if book.settled.iter().any(|settled| settled == id) || !book.held.insert(id.to_owned()) {
            return None;
        }
        Some(Claim { ledger: self.clone(), id: id.to_owned() })
    }

    fn holds(&self, id: &str) -> bool {
        self.book().held.contains(id)
    }
}

/// An ask being answered. Let go without an answer, it can be asked again.
pub(super) struct Claim {
    ledger: Ledger,
    id: String,
}

impl Claim {
    /// OpenCode has its answer, or no longer waits for one.
    pub fn settle(self) {
        let mut book = self.ledger.book();
        book.settled.push_back(self.id.clone());
        if book.settled.len() > SETTLED {
            book.settled.pop_front();
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.ledger.book().held.remove(&self.id);
    }
}

/// The asks of one turn, and when it next looks for ones it wasn't told of.
pub(super) struct Asking {
    ledger: Ledger,
    /// Those it took, by the native session that asked.
    taken: HashMap<String, String>,
    /// Sessions seen asking while another run is under way: whether each is that run's subagent.
    pub others: HashMap<String, bool>,
    /// Its events had a gap since it last looked.
    gap: bool,
    next: Instant,
}

impl Asking {
    pub fn new(ledger: Ledger) -> Self {
        Self {
            ledger,
            taken: HashMap::new(),
            others: HashMap::new(),
            gap: false,
            next: Instant::now() + SOON,
        }
    }

    pub fn claim(&mut self, id: &str, session: &str) -> Option<Claim> {
        let claim = self.ledger.claim(id)?;
        self.taken.insert(id.to_owned(), session.to_owned());
        Some(claim)
    }

    /// Those it still holds that OpenCode doesn't list as `open`: `(ask, session)`.
    pub fn closed(&mut self, open: &HashSet<&str>) -> Vec<(String, String)> {
        let ledger = &self.ledger;
        self.taken.retain(|id, _| ledger.holds(id));
        self.taken
            .iter()
            .filter(|(id, _)| !open.contains(id.as_str()))
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect()
    }

    /// Its events had a gap: an ask can have come in it.
    pub fn missed(&mut self) {
        self.gap = true;
        self.next = Instant::now();
    }

    pub fn after_gap(&self) -> bool {
        self.gap
    }

    pub fn due(&self) -> bool {
        Instant::now() >= self.next
    }

    /// It looked: at everything (`whole`), or some of it couldn't be read.
    pub fn looked(&mut self, whole: bool) {
        self.gap &= !whole;
        self.next = Instant::now() + if whole { AGAIN } else { SOON };
    }
}

/// Sends an ask's answer until OpenCode has it, or says it no longer waits for one. A request that
/// failed may have arrived, and sending the same answer again is safe: an ask takes only one.
/// False where OpenCode refuses the answer itself.
pub(super) async fn answer(caller: &Caller, method: Method, at: &str, body: Option<&Value>) -> bool {
    let mut pause = Duration::from_millis(500);
    loop {
        let failure = match caller.call(method.clone(), at, body, None).await {
            Ok(_) => return true,
            Err(failure) => failure,
        };
        match failure.status {
            Some(404 | 409) => return true,
            Some(status @ 400..=499) if status != 408 && status != 429 => {
                eprintln!("OpenCode refused an answer: {}", failure.message);
                return false;
            }
            _ => {}
        }
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}
