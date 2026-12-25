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
use tokio::{sync::Notify, time::Instant};

use super::server::Caller;

/// How often a refusal looks soon for an ask OpenCode has and this box hasn't heard of yet.
const UNHEARD: usize = 40;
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
pub(super) struct Ledger(Arc<Mutex<Book>>, Arc<Notify>);

#[derive(Default)]
struct Book {
    /// Each with the native session that waits for a permission: none for a question, or once it's
    /// to be refused.
    held: HashMap<String, Option<String>>,
    settled: VecDeque<String>,
}

impl Ledger {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The ask is the caller's to answer, unless someone holds it or it has its answer.
    fn claim(&self, id: &str, permission: Option<&str>) -> Option<Claim> {
        let mut book = self.book();
        if book.knows(id) {
            return None;
        }
        book.held.insert(id.to_owned(), permission.map(str::to_owned));
        Some(Claim { ledger: self.clone(), id: id.to_owned() })
    }

    fn holds(&self, id: &str) -> bool {
        self.book().held.contains_key(id)
    }
}

impl Book {
    fn knows(&self, id: &str) -> bool {
        self.held.contains_key(id) || self.settled.iter().any(|settled| settled == id)
    }
}

/// An ask being answered. Let go without an answer, it can be asked again.
pub(super) struct Claim {
    ledger: Ledger,
    id: String,
}

impl Claim {
    /// Waits until its session waits for no other permission: OpenCode refuses them all with one.
    pub async fn alone(&self, caller: &Caller, session: &str) {
        self.ledger.book().held.insert(self.id.clone(), None);
        self.ledger.1.notify_waiters();
        let mut unheard = UNHEARD;
        loop {
            let settled = self.ledger.1.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if self.ledger.book().held.values().flatten().any(|other| other == session) {
                settled.await;
                continue;
            }
            // (One it asked just now may still be on its way here, or is another holder's to answer.)
            let at = format!("api/session/{}/permission", super::server::encode(session));
            if let Ok(open) = caller.call(Method::GET, &at, None, None).await {
                let mut all = open["data"].as_array().into_iter().flatten().filter_map(|ask| ask["id"].as_str());
                let book = self.ledger.book();
                if all.all(|id| book.knows(id)) {
                    return;
                }
            }
            tokio::time::sleep(if unheard > 0 { Duration::from_millis(50) } else { Duration::from_secs(1) }).await;
            unheard = unheard.saturating_sub(1);
        }
    }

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
        self.ledger.1.notify_waiters();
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

    pub fn claim(&mut self, id: &str, session: &str, permission: bool) -> Option<Claim> {
        let claim = self.ledger.claim(id, permission.then_some(session))?;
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
