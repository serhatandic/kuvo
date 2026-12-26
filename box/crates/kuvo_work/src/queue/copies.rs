//! The Work Queue on the main computer (#5340): the main keeps every item, and every other computer
//! keeps a read copy of them.
//!
//! - The main counts each change as it's saved (`saved`, `steps`) and sends it straight on (`steps`):
//!   what it changed, and nothing else. Only to computers that are online; one that isn't asks when
//!   it's back.
//! - A computer that keeps a copy asks once on each connection (`ask`, with the check of its copy),
//!   and where a change isn't of the queue it has: it missed one. It gets those it lacks, or the
//!   whole queue in pages (`queue`) where the main doesn't know what it lacks. Where it lacks nothing
//!   it's told the check alone (`check`), as each minute with the activity that goes anyway. What it
//!   has of a later time than the whole queue goes to the main (`copyMerge`): the main may have been
//!   put back to an earlier day.
//! - A write made on the main answers once one other computer holds it, waiting up to two seconds
//!   (`confirm`): one is asked to say so (`hold`, `held`), another only where that one doesn't. One
//!   another computer asked for is held by that one: its answer brings the change along (`reply`).
//! - A computer that takes over as main first asks the others what they hold (`copyState`,
//!   `copyHas`), catches up from each distinct furthest copy (`copyGive`, `copyGiven`), and only then takes
//!   writes. A main that's no longer the main makes its queue its read copy.
//!
//! Writes from other computers reach the main through `items::main_writes`; what waits while the
//! main is away is in `waiting`.

mod deletions;
pub(super) mod files;
pub(super) mod older;
pub(super) mod reconcile;
pub(super) mod steps;
pub(super) mod waiting;

use super::store::{Error, Items, Store};
use files::{MainMark, Mark, Row, Took};
use kuvo_peers::{
    copies::{ASKING_AGAIN, Asking, Offer, Outbox, PAGE_BYTES, Pages, Post, Whole},
    directory::ComputerKey,
    relay::RelayHandle,
    setup_lists::Reader,
};
use kuvo_setup::SetupHandle;
use kuvo_wire::keys::Host;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use steps::{Diff, Position};
use tokio::{sync::broadcast, time::Instant};

pub(super) const FEATURE: &str = kuvo_peers::WORK_QUEUE_MAIN;
pub(super) const STEPS: &str = kuvo_peers::WORK_QUEUE_STEPS;
/// How long a write waits for another computer to hold it: the first one asked for half of it.
const CONFIRM: Duration = Duration::from_secs(2);
/// How long a new main waits for the others to say what they hold.
const ASKING: Duration = Duration::from_secs(5);
/// How long a new main waits for the furthest copy to arrive.
const GIVING: Duration = Duration::from_secs(30);
/// How long a write waits for a main that's catching up before it's refused.
const SETTLING: Duration = Duration::from_secs(8);
/// Changes of fewer bytes than this are sent without looking whether the whole queue is less.
const SMALL: usize = 64_000;

/// Who keeps the queue, as this computer sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Role {
    /// No setup (or one being merged): the queue is this computer's own, as before.
    Alone,
    /// This computer is the main, in this term.
    Main { setup: String, term: u64 },
    /// Another computer is the main.
    Member { setup: String, main: ComputerKey },
}

#[derive(Default)]
struct MainSide {
    /// The term this side sends in.
    setup: String,
    term: u64,
    /// The check each computer online is at once all that was posted to it is in.
    sent: HashMap<ComputerKey, String>,
    offers: HashMap<ComputerKey, Offer>,
    older: older::Followers,
    /// The computer that said last that it holds a change: it's asked again for the next one.
    holder: Option<ComputerKey>,
    /// The check another computer said it's at, and the one it was asked for.
    held: String,
    asked: String,
    catching: Option<CatchUp>,
}

/// The whole queue as it was at a check.
struct WholeQueue {
    at: Position,
    check: String,
    deletions_checked: bool,
    items: Items,
    /// What other computers asked for in them, by item.
    made: HashMap<String, Vec<String>>,
    /// The check it was asked from, which the main doesn't know.
    from: String,
}

impl Whole for WholeQueue {
    fn ends(&self) -> Vec<usize> {
        files::item_page_ends(&self.items, PAGE_BYTES)
    }

    fn page(&self, rows: std::ops::Range<usize>, page: usize, of: usize) -> Value {
        let mut value = json!({"queue":{"at":self.at,"check":self.check,"from":self.from,"page":page,"of":of,"rows":files::made_rows(&self.items[rows], &self.made)}});
        if self.deletions_checked && page + 1 == of { value["deleted"] = true.into(); }
        value
    }
}

/// What a computer said it holds, to a new main.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Holds {
    at: Position,
    check: String,
}

/// After a restore two queues can have the very same term and sequence.
/// The check already sent on every page identifies which queue was counted.
#[derive(Default)]
struct QueuePages {
    source: Option<(ComputerKey, String)>,
    pages: Pages<Row>,
}

impl QueuePages {
    fn add(&mut self, from: ComputerKey, check: &str, at: Position, page: usize, of: usize, rows: Vec<Row>) -> io::Result<Option<Vec<Row>>> {
        if !self.source.as_ref().is_some_and(|(key, held)| *key == from && held == check) {
            self.source = Some((from, check.into()));
            self.pages = Pages::default();
        }
        self.pages.add(at, page, of, rows)
    }
}

struct CatchUp {
    setup: String,
    term: u64,
    started: Instant,
    asked: HashSet<ComputerKey>,
    answers: HashMap<ComputerKey, Holds>,
    /// The checks of the furthest copies that are in already.
    taken: HashSet<String>,
    requested: HashSet<ComputerKey>,
    refused: HashMap<ComputerKey, Holds>,
    /// Copies as far as this computer's own that have something else.
    given: Option<files::Replica>,
    // Once discovery ends, retry only the local transition. A failed
    // attempt leaves its input intact.
    retry: Option<(Instant, Duration)>,
    giver: Option<(ComputerKey, Instant)>,
    pages: QueuePages,
}

impl CatchUp {
    fn new(setup: &str, term: u64) -> Self {
        Self {
            term,
            setup: setup.to_owned(),
            retry: None,
            started: Instant::now(),
            asked: HashSet::new(),
            answers: HashMap::new(),
            taken: HashSet::new(),
            requested: HashSet::new(),
            refused: HashMap::new(),
            given: None,
            giver: None,
            pages: QueuePages::default(),
        }
    }

    fn begin_takeover(&mut self, now: Instant) -> Result<Option<files::Replica>, Duration> {
        let delay = if let Some((next, delay)) = self.retry {
            if next > now {
                return Err(next - now);
            }
            (delay * 2).min(Duration::from_secs(300))
        } else {
            Duration::from_secs(5)
        };
        self.retry = Some((now + delay, delay));
        Ok(self.given.clone())
    }

    /// The next computer to take a copy from, where this one is at `own`: one that's furthest and
    /// holds something this one doesn't. One at a time, in a stable order.
    fn next_giver(&mut self, own: &Holds) -> Option<ComputerKey> {
        let best = self.answers.values().map(|holds| holds.at).max()?.max(own.at);
        if best == (0, 0) {
            return None;
        }
        let key = self.answers.iter()
            .filter(|(key, holds)| holds.at == best && !self.requested.contains(*key)
                && (holds.check.is_empty() || (holds.check != own.check && !self.taken.contains(&holds.check))))
            .map(|(key, _)| *key)
            .min()?;
        self.requested.insert(key);
        self.giver = Some((key, Instant::now()));
        self.pages = QueuePages::default();
        Some(key)
    }

    // Never replace a newer list with this computer's older one just because
    // its pages didn't fit. Another member can still supply the missing changes.
    fn missing_refused(&self, own: &Holds) -> bool {
        self.refused.values().any(|held| held.at >= own.at
            && (held.check.is_empty() || (held.check != own.check && !self.taken.contains(&held.check))))
    }

    fn discover<T>(&mut self, online: Vec<(ComputerKey, T)>) -> Vec<T> {
        // Recheck just the position when a refused giver comes back. Keep its
        // previous answer and request until a changed position is advertised.
        for key in self.refused.keys() {
            if !online.iter().any(|(peer, _)| peer == key) { self.asked.remove(key); }
        }
        online.into_iter().filter_map(|(key, host)| self.asked.insert(key).then_some(host)).collect()
    }

    fn offered(&mut self, from: ComputerKey, held: Holds) {
        if self.refused.get(&from).is_some_and(|previous| *previous != held) {
            self.refused.remove(&from);
            self.requested.remove(&from);
        }
        self.answers.insert(from, held);
    }

    /// A copy as far as this computer's own, or as another one given: each has each item as it
    /// changed last.
    fn receive(&mut self, copy: files::Replica, check: String) {
        self.taken.insert(check);
        self.given = Some(match self.given.take() {
            Some(before) => before.combine(copy),
            None => copy,
        });
    }
}

#[cfg(test)]
#[test]
fn refusing_an_oversize_queue_ends_the_request_until_the_queue_changes() {
    let mut member = MemberSide::default();
    let main = [1; 32];
    let now = Instant::now();
    assert!(member.asking.asks(main, now));
    let held = Holds { at: (1, 7), check: "a".into() };
    assert!(member.page(main, held.clone(), 0, 129, Vec::new()).is_err());
    assert_eq!(member.asking.due(main, now + ASKING_AGAIN), None);
    assert!(member.page(main, held, 1, 129, Vec::new()).unwrap().is_none());
    assert!(member.skip(main, Some("a"), None));
    assert!(member.skip(main, None, Some((1, 7))));
    assert!(!member.skip([2; 32], Some("a"), None));
    assert!(!member.skip(main, Some("b"), None));
    assert!(member.asking.asks(main, now + ASKING_AGAIN));
    assert!(member.page(main, Holds { at: (1, 8), check: "b".into() }, 0, 1, Vec::new()).unwrap().is_some());
    assert!(!member.skip(main, Some("a"), None));
}

#[cfg(test)]
#[test]
fn a_new_main_waits_for_a_changed_copy_after_a_refusal() {
    let mut catching = CatchUp::new("setup", 3);
    let own = Holds { at: (2, 1), check: "old".into() };
    let larger = Holds { at: (2, 2), check: "large".into() };
    let peer = [2; 32];
    assert_eq!(catching.discover(vec![(peer, 1)]), [1]);
    catching.offered(peer, larger.clone());
    assert_eq!(catching.next_giver(&own), Some(peer));
    catching.refused.insert(peer, larger.clone());
    catching.giver = None;
    assert!(catching.discover(vec![(peer, 1)]).is_empty());
    assert!(catching.discover::<usize>(vec![]).is_empty());
    assert_eq!(catching.discover(vec![(peer, 2)]), [2]);
    catching.offered(peer, larger);
    assert_eq!(catching.next_giver(&own), None);
    assert!(catching.missing_refused(&own));
    assert!(catching.discover::<usize>(vec![]).is_empty());
    assert_eq!(catching.discover(vec![(peer, 3)]), [3]);
    catching.offered(peer, Holds { at: (2, 3), check: "shorter".into() });
    assert_eq!(catching.next_giver(&own), Some(peer));
}

#[derive(Default)]
struct MemberSide {
    asking: Asking,
    checking_deletions: bool,
    /// Its last ask couldn't compare what was removed for good: the main was on a release that can't.
    /// One that updates is back so soon that the connection can look like the same one.
    deletions_unasked: bool,
    merge: Option<(ComputerKey, Offer)>,
    checking_merge: bool,
    pages: QueuePages,
    refused: Option<(ComputerKey, Holds)>,
    setup: String,
}

impl MemberSide {
    fn in_setup(&mut self, setup: &str) {
        if self.setup != setup {
            *self = Self { setup: setup.to_owned(), ..Self::default() };
        }
    }

    // Today's main advertises a check, the older release advertises a position.
    fn skip(&self, main: ComputerKey, check: Option<&str>, at: Option<Position>) -> bool {
        self.refused.as_ref().is_some_and(|(by, held)| {
            *by == main && check.map_or_else(|| at.is_none_or(|at| at == held.at), |check| check == held.check)
        })
    }

    fn page(&mut self, main: ComputerKey, held: Holds, page: usize, of: usize, rows: Vec<Row>) -> io::Result<Option<Vec<Row>>> {
        if self.skip(main, (!held.check.is_empty()).then_some(&held.check), Some(held.at)) { return Ok(None); }
        if self.refused.take().is_some() { self.pages = QueuePages::default(); }
        self.asking.arriving(Instant::now());
        match self.pages.add(main, &held.check, held.at, page, of, rows) {
            Ok(rows) => Ok(rows),
            Err(error) => {
                self.asking.answered(main);
                self.refused = Some((main, held));
                Err(error)
            }
        }
    }
}

/// The return trip shares the whole queue's ordered, one-page-at-a-time sender. The offer
/// stays in flight through its last page, however slowly the connection takes it.
struct Returning {
    setup: String,
    rows: Vec<Value>,
}

impl Whole for Returning {
    fn ends(&self) -> Vec<usize> {
        kuvo_peers::copies::page_ends(self.rows.iter().map(|row| row.to_string().len()), PAGE_BYTES)
    }

    fn page(&self, rows: std::ops::Range<usize>, _: usize, _: usize) -> Value {
        json!({"copyMerge":{"setup":self.setup,"rows":&self.rows[rows]}})
    }
}

// A return has no position in the main's list. New steps arriving while a
// page is in flight must not cause that page to be offered a second time.
const RETURN_POSITION: Position = (0, 0);

/// While another computer's act is being made here: what changes meanwhile goes to it with the
/// answer, not ahead of it.
pub(super) struct Answering {
    copies: Copies,
    to: ComputerKey,
}

impl Drop for Answering {
    fn drop(&mut self) {
        let mut answering = self.copies.0.answering.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = answering.get_mut(&self.to) {
            *count -= 1;
            if *count == 0 { answering.remove(&self.to); }
        }
    }
}

#[derive(Clone)]
pub(super) struct Copies(Arc<Inner>);

struct Inner {
    store: Store,
    setup: SetupHandle,
    peers: Reader,
    outbox: Outbox,
    /// The queue's writer lock: held while the copy and the queue trade places.
    lock: Box<dyn Fn(&'static std::panic::Location<'static>) -> Result<super::store::QueueLock, Error> + Send + Sync>,
    main: tokio::sync::Mutex<MainSide>,
    member: tokio::sync::Mutex<MemberSide>,
    /// The computers whose acts are being made here, and how many of each.
    answering: Mutex<HashMap<ComputerKey, usize>>,
    /// What others asked for lately, for computers on the release before.
    asked: Mutex<older::Asked>,
    /// A computer said it holds the queue as it was at a check.
    held: broadcast::Sender<String>,
    /// This computer's copy moved on.
    moved: tokio::sync::watch::Sender<()>,
}

fn rows_of(value: &Value) -> Result<Vec<Row>, Error> {
    serde_json::from_value(value.clone()).map_err(|error| io::Error::other(error).into())
}

fn diffs_of(value: &Value) -> Result<Vec<Diff>, Error> {
    serde_json::from_value(value.clone()).map_err(|error| io::Error::other(error).into())
}

/// The check of the main's queue with all that a mail of its brings.
pub(super) fn last_check(queue: &Value) -> Option<String> {
    let last = queue["steps"].as_array().and_then(|steps| steps.last()).map_or(&queue["check"], |last| &last["check"]);
    last.as_str().map(str::to_owned)
}

fn position(value: &Value) -> Option<Position> {
    Some((value["term"].as_u64()?, value["seq"].as_u64()?))
}

impl Copies {
    pub fn new(
        store: Store,
        setup: SetupHandle,
        peers: Reader,
        relay: Option<RelayHandle>,
        lock: impl Fn(&'static std::panic::Location<'static>) -> Result<super::store::QueueLock, Error> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Inner {
            store,
            setup,
            peers,
            outbox: Outbox::new(relay, "Work Queue copy", kuvo_peers::work_queue_mails),
            lock: Box::new(lock),
            main: Default::default(),
            member: Default::default(),
            answering: Default::default(),
            asked: Default::default(),
            held: broadcast::channel(64).0,
            moved: Default::default(),
        }))
    }

    pub fn role(&self) -> Role {
        let Some(setup) = self.0.setup.queue_setup().filter(|setup| !setup.merging) else {
            return Role::Alone;
        };
        if setup.main_here {
            return Role::Main { setup: setup.id, term: setup.epoch };
        }
        match kuvo_wire::keys::decode_exact(&setup.primary) {
            Some(main) => Role::Member { setup: setup.id, main },
            None => Role::Alone,
        }
    }

    /// This computer isn't the main any more: `main` is. Where that one leads by the number this one
    /// led by (neither heard of the other), the copy stays marked as this one's own: nothing of it is
    /// the new one's, and what it kept goes there (`files::replace_marked`).
    fn step_down(&self, setup: String, main: &ComputerKey, was: &MainMark) -> Result<(), Error> {
        let same = self.0.setup.queue_setup().is_some_and(|setup| setup.epoch == was.term);
        let own = self.0.peers.view().roster.here.filter(|_| same);
        files::step_down(&self.0.store, setup, kuvo_wire::keys::encode(own.as_ref().unwrap_or(main)), was.position())
    }

    /// The main, where writes go from here: a member whose main keeps the queue (it says so, or
    /// this computer holds a copy of it). None: write here, as before.
    pub fn main_for_writes(&self) -> Option<(ComputerKey, Value)> {
        let Role::Member { main, setup } = self.role() else {
            return None;
        };
        let view = self.0.peers.view();
        let keeps = view.advertises(&main, FEATURE)
            || files::read_mark(&self.0.store)
                .is_some_and(|mark| mark.setup == setup && mark.main == kuvo_wire::keys::encode(&main));
        if !keeps {
            return None;
        }
        let member = view.roster.member(&main)?;
        Some((
            main,
            json!({"key":kuvo_wire::keys::encode(&main),"name":member.name,"kind":member.kind}),
        ))
    }

    /// Where this computer is the main and still catching up: waits a while for it, so a write
    /// made just as it takes over (or as a computer that never held the queue first keeps it) is
    /// made rather than refused.
    pub async fn settle(&self) {
        let until = Instant::now() + SETTLING;
        while self.refusal().is_some() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn list_limit(&self, error: io::Error) -> Error {
        if let Some(home) = self.0.store.root.parent().and_then(std::path::Path::parent) {
            crate::notices::Notices::new(home).tell_apart(crate::notices::Notice {
                title: "The Work Queue couldn’t sync".into(),
                body: Some(error.to_string()),
                category: "work-queue".into(),
                ..Default::default()
            });
        }
        error.into()
    }

    /// Whether this computer is the main and caught up: it takes writes. Where it's the main and
    /// still catching up: the refusal to give.
    pub fn refusal(&self) -> Option<String> {
        let Role::Main { setup, term } = self.role() else {
            return None;
        };
        if self.ready(&setup, term) {
            return None;
        }
        if let Ok(main) = self.0.main.try_lock()
            && main.catching.as_ref().is_some_and(|catching| !catching.refused.is_empty())
        {
            return Some("The Work Queue is too large to sync. Make the computer with the complete list the main one, then shorten the list there.".into());
        }
        let here = self.0.peers.view().roster.name.clone();
        if self.0.store.saved.missing() {
            return Some(format!("The saved Work Queue database on {here} is missing. Turn on your other computers to get the list back."));
        }
        Some(format!(
            "{here} has just become the main computer and is catching up on the Work Queue. Try again in a moment."
        ))
    }

    /// Whether it took the queue over in this term.
    fn ready(&self, setup: &str, term: u64) -> bool {
        files::read_main(&self.0.store).is_some_and(|mark| mark.setup == setup && mark.term == term && mark.ready)
    }

    /// The other computers that keep copies, online.
    fn online(&self) -> Vec<(ComputerKey, Host)> {
        let view = self.0.peers.view();
        self.there().into_iter().filter(|(key, _)| view.advertises(key, STEPS)).collect()
    }

    /// The other computers online.
    fn there(&self) -> Vec<(ComputerKey, Host)> {
        let view = self.0.peers.view();
        if !view.relay_connected {
            return Vec::new();
        }
        let here = view.roster.here;
        view.roster
            .members
            .iter()
            .filter(|member| Some(member.key) != here)
            .filter(|member| !view.away(&member.key))
            .filter_map(|member| Some((member.key, member.host()?)))
            .collect()
    }

    /// Sends `value` after whatever was sent to `to` before, without waiting for it to go.
    fn send(&self, to: Host, value: Value) {
        self.0.outbox.post(to, Post::One(value));
    }

    fn host(&self, key: &ComputerKey) -> Option<Host> {
        self.0.peers.view().roster.member(key).and_then(|member| member.host())
    }

    fn send_to(&self, key: &ComputerKey, value: Value) {
        if let Some(host) = self.host(key) {
            self.send(host, value);
        }
    }

    /// Does `work` in the queue's turn, all of it on one thread (see `QueueLock`).
    #[track_caller]
    fn in_turn<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Self) -> Result<T, Error> + Send + 'static,
    ) -> impl std::future::Future<Output = Result<T, Error>> + Send + 'static {
        let (copies, by) = (self.clone(), std::panic::Location::caller());
        async move {
            tokio::task::spawn_blocking(move || {
                let _turn = (copies.0.lock)(by)?;
                work(&copies)
            })
            .await
            .map_err(io::Error::other)?
        }
    }

    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Store) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let store = self.0.store.clone();
        tokio::task::spawn_blocking(move || work(&store))
            .await
            .map_err(io::Error::other)?
    }

    /// One round: the main sends what changed, catches up first if it's new; a member asks for what
    /// it lacks and gives up being main once another is. When to come back.
    pub async fn round(&self) -> Result<Option<i64>, Error> {
        match self.role() {
            Role::Alone => {
                self.0.peers.confirm_queue(None);
                self.0.main.lock().await.catching = None;
                Ok(None)
            }
            Role::Main { setup, term } => {
                if !self.ready(&setup, term) {
                    self.0.peers.confirm_queue(None);
                    return self.catch_up(&setup, term).await;
                }
                let mut main = self.0.main.lock().await;
                // (Caught up: what it asked while it wasn't is over.)
                main.catching = None;
                let check = self.publish(&mut main, &setup, term, None).await?;
                let view = self.0.peers.view();
                let members = main.sent.iter().filter(|(key, sent)| **sent == check && view.supports_activity_revisions(key)).map(|(key, _)| *key).collect();
                self.0.peers.confirm_queue(Some(kuvo_peers::setup_lists::QueueRevision { check, members }));
                Ok((!self.older().is_empty()).then(|| kuvo_store::now_ms() + older::SAYING.as_millis() as i64 + 1))
            }
            Role::Member { setup, main } => {
                self.0.peers.confirm_queue(None);
                self.0.main.lock().await.catching = None;
                self.member_round(setup, main).await
            }
        }
    }

    async fn member_round(&self, setup: String, main: ComputerKey) -> Result<Option<i64>, Error> {
        let (was_main, mark) = self.blocking(|store| Ok((files::checked_main(store)?, files::checked_mark(store)?))).await?;
        let sender = kuvo_wire::keys::encode(&main);
        let drops = {
            let (copies, setup) = (self.clone(), setup.clone());
            move |mark: &Mark| mark.setup != setup ||
                (mark.main != sender && copies.0.peers.view().lacks(&main, FEATURE))
        };
        let stepping_down = {
            let (copies, setup) = (self.clone(), setup.clone());
            move |mark: &MainMark| mark.setup == setup && copies.0.peers.view().advertises(&main, FEATURE)
        };
        if mark.as_ref().is_some_and(&drops) || was_main.as_ref().is_some_and(&stepping_down) {
            let mut counting = self.0.main.lock().await;
            let held = setup.clone();
            let stepped_down = self.in_turn(move |copies| {
                if copies.role() != (Role::Member { setup: held.clone(), main }) { return Ok(None); }
                let store = &copies.0.store;
                let (was_main, mark) = (files::checked_main(store)?, files::checked_mark(store)?);
                if mark.as_ref().is_some_and(drops) {
                    files::remove_copy(store)?;
                }
                let Some(was) = was_main.filter(stepping_down) else { return Ok(Some(false)) };
                copies.step_down(held, &main, &was)?;
                Ok(Some(true))
            }).await?;
            match stepped_down {
                None => return Ok(None),
                Some(true) => *counting = MainSide::default(),
                Some(false) => {}
            }
        }
        let view = self.0.peers.view();
        if !view.relay_connected || view.away(&main) || !view.advertises(&main, FEATURE) {
            let mut member = self.0.member.lock().await;
            if !member.skip(main, None, None) { member.asking.gone(); }
            return Ok(None);
        }
        let held_setup = setup.clone();
        let waiting_merges = self.blocking(move |store| Ok(!store.view()?.items(&super::saved::Place::Merge(held_setup)).is_empty())).await?;
        let mut member = self.0.member.lock().await;
        member.in_setup(&setup);
        if !waiting_merges || member.merge.as_ref().is_some_and(|(to, _)| *to != main) {
            member.merge = None;
            member.checking_merge = false;
        }
        if waiting_merges && member.merge.is_none() && let Some(to) = self.host(&main) {
            let held = setup.clone();
            let patches = view.advertises(&main, kuvo_peers::WORK_QUEUE_RECOVERY);
            let rows = self.blocking(move |store| files::returning(store, &held, patches)).await?;
            if !rows.is_empty() {
                let (offer, sent) = Offer::new(&setup, RETURN_POSITION);
                self.0.outbox.post(to, Post::Whole(Arc::new(Returning { setup: setup.clone(), rows }), sent));
                member.merge = Some((main, offer));
            }
        }
        // After posting, first ask for what the main has now. Only what still hasn't made
        // it after the answer goes again. A lost answer repeats the small ask alone.
        let check = !member.checking_merge && member.merge.as_ref().is_some_and(|(_, offer)| !offer.answers(&setup, RETURN_POSITION));
        member.checking_merge |= check;
        let check = check || member.deletions_unasked && view.advertises(&main, kuvo_peers::WORK_QUEUE_RECOVERY);
        let due = member.asking.due(main, Instant::now());
        drop(member);
        if check || due == Some(Duration::ZERO) {
            self.ask(&setup, main, None).await?;
        }
        let due = self.0.member.lock().await.asking.due(main, Instant::now());
        let wait = due.into_iter().chain(waiting_merges.then_some(ASKING_AGAIN)).min();
        Ok(wait.map(|wait| kuvo_store::now_ms() + wait.as_millis() as i64 + 1))
    }

    /// The main's queue: where it is, and its check.
    async fn counted(&self, setup: &str, term: u64) -> Result<(MainMark, String, Items), Error> {
        let (mark, items) = self.blocking(files::main_items).await?
            .filter(|(mark, _)| mark.setup == setup && mark.term == term && mark.ready)
            .filter(|_| self.role() == (Role::Main { setup: setup.into(), term }))
            .ok_or_else(|| io::Error::from(io::ErrorKind::WouldBlock))?;
        let check = mark.checked(&items);
        Ok((mark, check, items))
    }

    /// Sends each computer online the changes it lacks, but `not` one that's told in another way. The
    /// check of the queue with them. One of them is asked to say that it holds them, unless the
    /// computer that asked for them will, with its answer. (Posted under the main's side, so each gets them in order, after any whole queue
    /// posted to it before.)
    async fn publish(&self, main: &mut MainSide, setup: &str, term: u64, not: Option<ComputerKey>) -> Result<String, Error> {
        let (_, check, _) = self.counted(setup, term).await?;
        if main.setup != setup || main.term != term {
            *main = MainSide { setup: setup.into(), term, ..MainSide::default() };
        }
        let mut online = self.online();
        main.sent.retain(|key, _| online.iter().any(|(each, _)| each == key));
        main.offers.retain(|key, _| online.iter().any(|(each, _)| each == key));
        online.sort_by_key(|(key, _)| Some(*key) != main.holder);
        let answering: HashSet<ComputerKey> = self.0.answering.lock().unwrap_or_else(PoisonError::into_inner).keys().copied().collect();
        let mut holds = not.is_none() && answering.is_empty();
        let mut lacking = HashMap::<(String, bool), Option<(Value, String)>>::new();
        for (key, host) in online {
            if Some(key) == not || answering.contains(&key) {
                continue;
            }
            let before = main.sent.insert(key, check.clone());
            if before.as_ref() == Some(&check) {
                continue;
            }
            let compact = self.0.peers.view().advertises(&key, kuvo_peers::WORK_QUEUE_RECOVERY);
            let steps = match before {
                None => None,
                Some(before) => match lacking.get(&(before.clone(), compact)) {
                    Some(steps) => steps.clone(),
                    None => {
                        let steps = self.changes(setup, before.clone(), compact).await?.map(|(steps, last)| (json!({"steps":steps}), last))
                            .filter(|(value, _)| self.0.outbox.fits(value));
                        lacking.insert((before, compact), steps.clone());
                        steps
                    }
                },
            };
            let Some((mut value, last)) = steps else {
                // (One that just came, or that can't be sent just the changes: it asks where it lacks any.)
                self.send(host, json!({"check":check}));
                continue;
            };
            if std::mem::take(&mut holds) && !main.offers.get(&key).is_some_and(Offer::sending) {
                value["hold"] = true.into();
                main.asked = last.clone();
            }
            main.sent.insert(key, last);
            self.send(host, value);
        }
        self.tell_older(main, setup, term).await?;
        Ok(check)
    }

    /// The changes since the queue held here was at `check`, and the check they end at. None: that's
    /// not known any more.
    async fn changes(&self, setup: &str, check: String, compact: bool) -> Result<Option<(Vec<Value>, String)>, Error> {
        let setup = setup.to_owned();
        self.blocking(move |store| Ok(files::changes_since(store, &setup, &check)?
            .map(|(steps, last)| (steps::for_peer(steps, compact), last)))).await
    }

    /// Where the main is in its count of changes, once it's sent them on.
    pub async fn main_position(&self) -> Option<Position> {
        let Role::Main { setup, term } = self.role() else {
            return None;
        };
        self.publish(&mut *self.0.main.lock().await, &setup, term, None).await.ok()?;
        Some(self.counted(&setup, term).await.ok()?.0.position())
    }

    /// After a write on the main: sent on, and held by one other computer (up to two seconds),
    /// unless none is online.
    pub async fn confirm(&self) {
        if let Err(error) = self.confirmed().await {
            eprintln!("Work Queue copy: {error}");
        }
    }

    async fn confirmed(&self) -> Result<(), Error> {
        let Role::Main { setup, term } = self.role() else {
            return Ok(());
        };
        if !self.ready(&setup, term) {
            return Ok(());
        }
        let mut said = self.0.held.subscribe();
        let mut main = self.0.main.lock().await;
        let check = self.publish(&mut main, &setup, term, None).await?;
        if main.held == check {
            return Ok(());
        }
        // (One that's still being sent the whole queue holds the write only once all of it is in:
        // it isn't waited for.)
        let mut others: Vec<_> = self.online().into_iter()
            .filter(|(key, _)| main.sent.get(key) == Some(&check) && !main.offers.get(key).is_some_and(Offer::sending))
            .collect();
        others.sort_by_key(|(key, _)| Some(*key) != main.holder);
        // (One on the release before says by itself what it holds.)
        if others.is_empty() && !main.older.were_sent(&check) {
            return Ok(());
        }
        let hold = json!({"check":check,"hold":true});
        if main.asked != check && let Some((_, host)) = others.first() {
            main.asked = check.clone();
            self.send(host.clone(), hold.clone());
        }
        drop(main);
        let mut holding = async || loop {
            match said.recv().await {
                Ok(held) if held == check => return,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
        };
        if tokio::time::timeout(CONFIRM / 2, holding()).await.is_err() {
            for (_, host) in others { self.send(host, hold.clone()); }
            let _ = tokio::time::timeout(CONFIRM / 2, holding()).await;
        }
        Ok(())
    }

    /// Another computer's act is being made here, until its answer goes (`reply`).
    pub fn answering(&self, to: ComputerKey) -> Answering {
        *self.0.answering.lock().unwrap_or_else(PoisonError::into_inner).entry(to).or_default() += 1;
        Answering { copies: self.clone(), to }
    }

    /// Answers a computer's act, with the changes it lacks along: once it has the answer, it holds
    /// what it asked for. Where there's none to send (it was made before, or changed nothing), the
    /// check says so.
    pub async fn reply(&self, act: Answering, host: Host, id: &str, answer: kuvo_peers::Answered<'_>) {
        let to = act.to;
        let mut main = self.0.main.lock().await;
        drop(act);
        let acted = |status: u16, value: &Value| json!({"acted":{"id":id,"status":status,"value":value}});
        let mut check_only = None;
        if self.is_older(&to) && let Role::Main { setup, term } = self.role() {
            let _ = self.publish(&mut main, &setup, term, None).await;
        }
        if let Role::Main { setup, term } = self.role()
            && self.0.peers.view().advertises(&to, STEPS)
            && let Ok(check) = self.publish(&mut main, &setup, term, Some(to)).await
        {
            let lacks = match main.sent.insert(to, check.clone()) {
                Some(before) if before != check => self.changes(&setup, before,
                    self.0.peers.view().advertises(&to, kuvo_peers::WORK_QUEUE_RECOVERY)).await.ok().flatten(),
                _ => None,
            };
            let with = lacks.and_then(|(steps, last)| {
                let mut value = acted(answer.status, &answer.value);
                value["steps"] = steps.into();
                self.0.outbox.fits(&value).then_some((value, last))
            });
            match with {
                Some((with, last)) => {
                    main.sent.insert(to, last.clone());
                    main.held = last;
                    self.send(host, with);
                    return;
                }
                None => check_only = Some(check),
            }
        }
        // Without steps the member still needs the check, even when the answer
        // itself is too large. Keep the reply in order with this member's copy.
        let mails = kuvo_peers::answer_mails(answer, kuvo_store::now_ms(), |status, value| {
            let mut reply = acted(status, &value);
            if let Some(check) = &check_only {
                reply["check"] = check.as_str().into();
            }
            reply
        });
        self.0.outbox.post(host, Post::Reply(mails));
    }

    /// Waits until what came along with the main's answer to an act is in (`received` takes it in,
    /// after all that came before it), so what's shown here has what was asked for by the time it's
    /// told. False: it isn't here yet.
    pub async fn has(&self, main: ComputerKey, check: Option<String>) -> bool {
        let Some(check) = check else { return true };
        let mut moved = self.0.moved.subscribe();
        let here = async {
            loop {
                let Role::Member { setup, main: now } = self.role() else { return true };
                if now != main { return true; }
                let check = check.clone();
                if self.blocking(move |store| files::has_check(store, &setup, &check)).await.unwrap_or(false) {
                    return true;
                }
                if moved.changed().await.is_err() { return false; }
            }
        };
        tokio::time::timeout(CONFIRM, here).await.unwrap_or(false)
    }

    /// A new main: asks the others what they hold, takes in the furthest copy, then takes writes.
    async fn catch_up(
        &self,
        setup: &str,
        term: u64,
    ) -> Result<Option<i64>, Error> {
        let now = kuvo_store::now_ms();
        let mut main = self.0.main.lock().await;
        if main.catching.as_ref().is_none_or(|catching| catching.setup != setup || catching.term != term) {
            main.catching = Some(CatchUp::new(setup, term));
        } else if main.catching.as_ref().is_some_and(|catching| catching.retry.is_some()) {
            return self.commit_takeover(setup, term, main).await;
        }
        // (One that comes online meanwhile is asked too.)
        let catching = main.catching.as_mut().expect("catching up");
        let mut deleted = None;
        for host in catching.discover(self.online().into_iter().chain(self.older()).collect()) {
            let mut ask = json!({"setup":setup,"term":term});
            if self.0.peers.view().advertises(&host.key, kuvo_peers::WORK_QUEUE_RECOVERY) {
                if deleted.is_none() { deleted = Some(self.deletion_check(setup).await?); }
                ask["deleted"] = json!(deleted);
            }
            self.send(host, json!({"copyState":ask}));
        }
        if let Some((giver, since)) = catching.giver {
            if since.elapsed() < GIVING && !self.0.peers.view().away(&giver) {
                return Ok(Some(now + 1_000));
            }
            eprintln!("Work Queue: one of the furthest copies didn't arrive.");
            catching.giver = None;
            catching.pages = QueuePages::default();
        }
        // (With no one asked yet, it waits the while anyway where it held the queue under another
        // main, and there are others in the setup: they may not be heard yet. One that never held
        // it under another main (the main before the update, or alone) has no one to wait for. Where
        // an earlier version's list is here in its files, not moved: the others have what it held.)
        let view = self.0.peers.view();
        let others = view.roster.members.iter().any(|member| Some(member.key) != view.roster.here);
        let held_before = self.blocking(|store| Ok(files::read_main(store).is_some() || files::read_mark(store).is_some() || store.has_older_files() || store.saved.missing())).await?;
        let answered = (!others || !held_before || !catching.asked.is_empty())
            && catching.asked.iter().all(|key| catching.answers.contains_key(key));
        if !answered && catching.started.elapsed() < ASKING {
            return Ok(Some(now + 500));
        }
        self.advance(setup, term, main).await
    }

    /// Keep the same turn through selection and commitment. A timer round
    /// cannot finish without what was just delivered by the last giver.
    async fn advance(
        &self,
        setup: &str,
        term: u64,
        mut main: tokio::sync::MutexGuard<'_, MainSide>,
    ) -> Result<Option<i64>, Error> {
        let held = setup.to_owned();
        let own = self.blocking(move |store| files::held(store, &held)).await?.map_or_else(
            || Holds { at: (0, 0), check: String::new() }, |(at, check)| Holds { at, check });
        let catching = main.catching.as_mut().expect("catching up");
        if let Some(giver) = catching.next_giver(&own) {
            // What it was as the main before is its copy now, which the others' changes are taken into.
            let held = setup.to_owned();
            self.in_turn(move |copies| {
                let store = &copies.0.store;
                if copies.role() != (Role::Main { setup: held.clone(), term }) || copies.ready(&held, term) { return Ok(()); }
                let Some(was) = files::checked_main(store)?.filter(|was| was.setup == held) else { return Ok(()) };
                let here = copies.0.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key)).unwrap_or_default();
                files::step_down(store, held, here, was.position())
            }).await?;
            self.send_to(&giver, json!({"copyGive":{"setup":setup,"term":term,"from":own.check}}));
            return Ok(Some(kuvo_store::now_ms() + 1_000));
        }
        if catching.missing_refused(&own) { return Ok(None); }
        // Its own list went missing, and nobody gave one: that isn't an empty list. It goes on asking,
        // also one that was asked already: it may have been starting, or its copy didn't arrive.
        if catching.given.is_none() && self.0.store.saved.missing() {
            if catching.started.elapsed() >= GIVING { *catching = CatchUp::new(setup, term); }
            return Ok(Some(kuvo_store::now_ms() + ASKING.as_millis() as i64));
        }
        self.commit_takeover(setup, term, main).await
    }

    async fn commit_takeover(
        &self,
        setup: &str,
        term: u64,
        mut main: tokio::sync::MutexGuard<'_, MainSide>,
    ) -> Result<Option<i64>, Error> {
        let catching = main.catching.as_mut().expect("catching up");
        let given = match catching.begin_takeover(Instant::now()) {
            Ok(copy) => copy,
            Err(wait) => return Ok(Some(kuvo_store::now_ms() + wait.as_millis() as i64 + 1)),
        };
        // It counts on from the furthest anyone is at in its term.
        let heard = catching.answers.values().filter(|holds| holds.at.0 == term).map(|holds| holds.at.1).max().unwrap_or(0);
        enum Took { Over, Already, NotMain }
        let held = setup.to_owned();
        let took = self.in_turn(move |copies| {
            if copies.role() != (Role::Main { setup: held.clone(), term }) { return Ok(Took::NotMain); }
            // (One that took the queue over in this term already doesn't take it over again.)
            if copies.ready(&held, term) { return Ok(Took::Already); }
            let store = &copies.0.store;
            let own = files::held(store, &held)?.map_or(0, |((_, seq), _)| seq);
            let mark = MainMark { setup: held, term, seq: own.max(heard), ready: true, check: String::new() };
            files::take_over(store, &mark, given)?;
            Ok(Took::Over)
        }).await?;
        if matches!(took, Took::NotMain) { return Ok(None); }
        *main = MainSide::default();
        // (Each other computer asks it as it sees it's the main.)
        Ok(Some(kuvo_store::now_ms()))
    }

    /// Mail for the copies; true where it was one.
    pub async fn received(
        &self,
        from: ComputerKey,
        queue: &Value,
    ) -> Result<bool, Error> {
        let role = self.role();
        let setup = match &role {
            Role::Alone => return Ok(false),
            Role::Main { setup, .. } | Role::Member { setup, .. } => setup.clone(),
        };
        // (What an answer to an act brings along: the answer itself isn't taken here.)
        let acted = !queue["acted"].is_null();
        if ["steps", "queue", "check"].iter().any(|name| queue.get(name).is_some()) {
            if matches!(&role, Role::Member { main, .. } if *main == from) {
                self.taken(&setup, from, queue).await?;
            }
            return Ok(!acted);
        }
        if let Some(ask) = queue["ask"].as_str() {
            if let Role::Main { term, .. } = role && self.ready(&setup, term) {
                self.answer_ask(&setup, term, from, ask, &queue["deleted"]).await?;
            }
            return Ok(true);
        }
        if let Some(check) = queue["held"].as_str() {
            if matches!(role, Role::Main { .. }) {
                let mut main = self.0.main.lock().await;
                (main.holder, main.held) = (Some(from), check.to_owned());
                let _ = self.0.held.send(check.to_owned());
            }
            return Ok(true);
        }
        let field = |name: &str| queue.get(name).filter(|value| value["setup"] == setup.as_str());
        if let Some(deleted) = field("copyDeletes") {
            if matches!(role, Role::Main { .. }) || matches!(role, Role::Member { main,.. } if main == from) {
                self.take_deleted(&setup, from, deleted).await?;
            }
        } else if let Some(asked) = field("copyState") {
            if asked["deleted"].is_string() { self.compare_deleted(&setup, from, &asked["deleted"]).await?; }
            // (Any computer of the setup may ask: one taking over may be known as the main here a
            // little after it asks.)
            let held = setup.clone();
            let (at, check) = self.blocking(move |store| files::held(store, &held)).await?.unwrap_or_default();
            self.send_to(&from, json!({"copyHas":{"setup":setup,"term":asked["term"],"has":{"term":at.0,"seq":at.1},"check":check}}));
        } else if let Some(has) = field("copyHas") {
            let mut main = self.0.main.lock().await;
            if let Some(catching) = main.catching.as_mut().filter(|catching| {
                catching.setup == setup && has["term"] == catching.term && catching.retry.is_none()
            })
                && let Some(at) = position(&has["has"])
            {
                catching.offered(from, Holds { at, check: has["check"].as_str().unwrap_or_default().into() });
            } else if let Role::Main { term, .. } = role && let Some(at) = position(&has["has"]) {
                drop(main);
                self.older_ahead(&setup, term, from, at).await?;
            }
        } else if let Some(merge) = field("copyMerge") {
            // (A computer that held the queue under an earlier main gives what it changed later.)
            if let Role::Main { term, .. } = role
                && self.ready(&setup, term)
            {
                let rows = merge["rows"].as_array().cloned().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
                let retired = if !rows.is_empty() {
                    let held = setup.clone();
                    let merged = self.in_turn(move |copies| {
                        if copies.role() != (Role::Main { setup: held.clone(), term }) || !copies.ready(&held, term) {
                            return Ok(None);
                        }
                        files::returned(&copies.0.store, rows).map(Some)
                    }).await?;
                    let Some(retired) = merged else { return Ok(true) };
                    retired
                } else { Vec::new() };
                self.publish(&mut *self.0.main.lock().await, &setup, term, None).await?;
                if !retired.is_empty() {
                    self.send_to(&from, json!({"copyMerged":{"setup":setup,"retired":retired}}));
                }
            }
        } else if let Some(merged) = field("copyMerged").filter(|_| matches!(&role, Role::Member { main, .. } if *main == from)) {
            let retired: Vec<files::RetiredMerge> = serde_json::from_value(merged["retired"].clone()).map_err(io::Error::other)?;
            self.in_turn(move |copies| {
                if copies.role() != (Role::Member { setup: setup.clone(), main: from }) { return Ok(()); }
                files::retire_merges(&copies.0.store, &setup, &retired)
            }).await?;
        } else if let Some(asked) = field("copyGive") {
            self.give(&setup, &from, asked).await?;
        } else if let Some(given) = field("copyGiven") {
            self.take_given(&setup, from, given).await?;
        } else {
            return self.from_older(&role, &setup, from, queue).await;
        }
        Ok(true)
    }

    /// What this computer's main sent for its copy: changes, a page of the whole queue, or where it
    /// is alone.
    async fn taken(&self, setup: &str, main: ComputerKey, said: &Value) -> Result<(), Error> {
        let page = &said["queue"];
        let last = last_check(said);
        let mut member = self.0.member.lock().await;
        member.in_setup(setup);
        let whole = if page.is_null() {
            if member.skip(main, last.as_deref(), None) { return Ok(()); }
            member.refused = None;
            None
        } else {
            let Ok(at) = serde_json::from_value::<Position>(page["at"].clone()) else { return Ok(()) };
            let (Some(check), Some(number), Some(of)) = (page["check"].as_str(), page["page"].as_u64(), page["of"].as_u64()) else { return Ok(()) };
            let held = Holds { at, check: check.into() };
            // A page in transit changes no local file. Only the completed
            // queue needs the writer lock.
            let Some(rows) = member.page(main, held, number as usize, of as usize, rows_of(&page["rows"])?).map_err(|error| self.list_limit(error))? else { return Ok(()) };
            let from = page["from"].as_str().unwrap_or_default().to_owned();
            Some((Mark { setup: setup.into(), main: kuvo_wire::keys::encode(&main), term: at.0, seq: at.1, check: check.into() }, rows, from))
        };
        drop(member);
        let what = if let Some((.., from)) = &whole {
            files::Said::Whole(from.clone())
        } else if !said["steps"].is_null() {
            files::Said::Changes(diffs_of(&said["steps"])?)
        } else if said["hold"] == true {
            files::Said::Hold
        } else {
            files::Said::At
        };
        let answers = whole.is_some() || said["from"].is_string();
        let withholds = self.0.peers.view().advertises(&main, kuvo_peers::WORK_QUEUE_RECOVERY);
        let (held, sender) = (setup.to_owned(), kuvo_wire::keys::encode(&main));
        // (What changes nothing here, as most of a minute's mail, never takes the queue's turn.)
        let check = whole.as_ref().map(|(mark, ..)| mark.check.clone()).or_else(|| last.clone()).unwrap_or_default();
        let (what, still) = {
            let (setup, sender, check) = (held.clone(), sender.clone(), check.clone());
            self.blocking(move |store| {
                let still = files::as_it_is(store, &setup, &sender, &check, &what)?;
                Ok((what, still))
            }).await?
        };
        let took = if still.is_some() { still } else { self.in_turn(move |copies| {
            let store = &copies.0.store;
            if copies.role() != (Role::Member { setup: held.clone(), main }) {
                return Ok(None);
            }
            if let Some(was) = files::checked_main(store)?.filter(|was| was.setup == held) {
                copies.step_down(held.clone(), &main, &was)?;
            }
            if let Some((mark, rows, from)) = whole {
                if files::replaces(store, &held, &mark.check, &from)? {
                    files::replace_marked_of(store, mark, rows, withholds)?;
                    if files::checked_mark(store)?.is_some_and(|mark| mark.check.is_empty()) {
                        return Ok(Some(Took::Not(files::copy_check(store, &held)?)));
                    }
                } else {
                    files::stands(store, &held, &sender, &mark.check)?;
                }
                return Ok(Some(Took::In));
            }
            if let files::Said::Changes(diffs) = &what {
                let took = files::take_steps_of(store, &held, &sender, diffs, withholds)?;
                if took == Took::In && files::checked_mark(store)?.is_some_and(|mark| mark.check.is_empty()) {
                    return Ok(Some(Took::Not(files::copy_check(store, &held)?)));
                }
                return Ok(Some(took));
            }
            if matches!(what, files::Said::At) && let Some(ahead) = files::ahead_of(store, &held, &check)? {
                return Ok(Some(Took::Not(ahead)));
            }
            Ok(Some(if files::stands(store, &held, &sender, &check)? { Took::In } else { Took::Not(files::copy_check(store, &held)?) }))
        }).await? };
        match took {
            None => return Ok(()),
            Some(Took::In) => {
                self.0.moved.send_replace(());
                if answers || said["steps"].is_null() {
                    let mut member = self.0.member.lock().await;
                    if said["deleted"] == true { member.checking_deletions = false; }
                    // A request to hold the current check may cross the receipt check.
                    // Keep asking until the main actually answers it.
                    let receipt = answers || said["check"].is_string() && said["hold"] != true;
                    if !member.checking_merge || receipt {
                        // Queue data alone cannot acknowledge a separate exchange
                        // of deletion receipts. Recheck the two summaries on timeout.
                        if !member.checking_deletions { member.asking.answered(main); }
                        if member.checking_merge {
                            member.merge = None;
                            member.checking_merge = false;
                        }
                    }
                }
                if said["hold"] == true && let Some(check) = last {
                    self.send_to(&main, json!({"held":check}));
                }
            }
            // The main's changes from this very check don't lead where the main says: this copy isn't
            // what its check says. It takes the whole queue.
            Some(Took::Not(own)) if !own.is_empty() && said["from"] == own.as_str() => {
                eprintln!("Work Queue copy: it wasn't the main's queue as it was at {own}; taking all of it.");
                self.0.member.lock().await.asking.answered(main);
                self.ask(setup, main, Some(String::new())).await?;
            }
            Some(Took::Not(_)) => self.ask(setup, main, None).await?,
        }
        Ok(())
    }

    /// Asks the main for what this computer's copy lacks, unless an ask is still to be answered.
    async fn ask(&self, setup: &str, main: ComputerKey, from: Option<String>) -> Result<(), Error> {
        let recovery = self.0.peers.view().advertises(&main, kuvo_peers::WORK_QUEUE_RECOVERY);
        {
            let mut member = self.0.member.lock().await;
            member.in_setup(setup);
            if member.skip(main, None, None) || !member.asking.asks(main, Instant::now()) {
                return Ok(());
            }
            // Reserve both checks before yielding to read the copy. A
            // matching announcement during that read answers neither one.
            member.checking_deletions = recovery;
            member.deletions_unasked = !recovery;
        }
        if self.asked_older(setup, main).await? {
            return Ok(());
        }
        let from = match from {
            Some(from) => from,
            None => {
                let setup = setup.to_owned();
                self.blocking(move |store| files::copy_check(store, &setup)).await?
            }
        };
        let mut ask = json!({"ask":from});
        if recovery {
            ask["deleted"] = self.deletion_check(setup).await?.into();
        }
        self.send_to(&main, ask);
        Ok(())
    }

    /// The main answers a computer whose copy is at `from`: the changes it lacks, or the whole queue.
    /// Either is posted under the main's side, so what's counted later goes after it; nothing waits
    /// for the mail to go.
    async fn answer_ask(&self, setup: &str, term: u64, from: ComputerKey, at: &str, deleted: &Value) -> Result<(), Error> {
        let mut main = self.0.main.lock().await;
        let check = self.publish(&mut main, setup, term, Some(from)).await?;
        let Some(to) = self.host(&from) else {
            return Ok(());
        };
        main.sent.insert(from, check.clone());
        if at == check {
            let mut answer = json!({"check":check});
            if self.compare_before_steps(setup, from, deleted, &[]).await? {
                answer["deleted"] = true.into();
            }
            main.held = check.clone();
            self.send(to, answer);
            return Ok(());
        }
        let compact = self.0.peers.view().advertises(&from, kuvo_peers::WORK_QUEUE_RECOVERY);
        let steps = if at.is_empty() { None } else { self.changes(setup, at.into(), compact).await? };
        let (mark, now, items) = self.counted(setup, term).await?;
        if let Some((steps, last)) = steps {
            let mut value = json!({"steps":steps,"from":at});
            let size = value.to_string().len();
            let whole = || items.iter().map(|item| serde_json::to_string(&*item.saved).map_or(0, |text| text.len())).sum::<usize>();
            if self.0.outbox.fits(&value) && (size < SMALL || size < whole()) {
                main.sent.insert(from, last);
                if self.compare_before_steps(setup, from, deleted, &steps).await? {
                    value["deleted"] = true.into();
                }
                self.send(to, value);
                return Ok(());
            }
        }
        let deletions_checked = self.compare_before_steps(setup, from, deleted, &[]).await?;
        // A withheld row changes the member's starting check. While the
        // receipts still differ, repeat only that exchange. Resending the
        // same rows cannot make the member accept the deleted item, however
        // long the exchange takes.
        if main.offers.get(&from).is_some_and(|offer| offer.answers(at, mark.position())
            || deleted.is_string() && !deletions_checked && !at.is_empty() && offer.arrived(at, mark.position())) {
            return Ok(());
        }
        // (The queue and what was asked for in it of one moment. Where it has moved on since, the next
        // `publish` sends the change it moved on by.)
        let (mark, now, items, made) = match self.blocking(files::main_queue).await? {
            Some((later, items, made)) if later.setup == mark.setup && later.term == mark.term => {
                let check = later.checked(&items);
                (later, check, items, made)
            }
            _ => (mark, now, items, HashMap::new()),
        };
        main.sent.insert(from, now.clone());
        let (offer, sent) = Offer::new(at, mark.position());
        self.0.outbox.post(to, Post::Whole(Arc::new(WholeQueue { at: mark.position(), check: now, deletions_checked, items, made, from: at.into() }), sent));
        main.offers.insert(from, offer);
        Ok(())
    }

    /// Gives a new main what it lacks of what this computer holds: the changes since `from`, or all
    /// of it.
    async fn give(&self, setup: &str, to: &ComputerKey, asked: &Value) -> Result<(), Error> {
        let term = &asked["term"];
        if let Some(from) = asked["from"].as_str().filter(|from| !from.is_empty())
            && let Some((steps, _)) = self.changes(setup, from.into(),
                self.0.peers.view().advertises(to, kuvo_peers::WORK_QUEUE_RECOVERY)).await?
        {
            let value = json!({"copyGiven":{"setup":setup,"term":term,"from":from,"steps":steps}});
            if self.0.outbox.fits(&value) {
                self.send_to(to, value);
                return Ok(());
            }
        }
        let held = setup.to_owned();
        let Some((files::Replica { at, rows }, check)) = self.blocking(move |store| files::Replica::held(store, &held)).await? else { return Ok(()) };
        let pages = files::pages(rows, PAGE_BYTES);
        let of = pages.len();
        for (page, rows) in pages.into_iter().enumerate() {
            self.send_to(to, json!({"copyGiven":{"setup":setup,"term":term,"has":{"term":at.0,"seq":at.1},"check":check,
                "page":page,"of":of,"rows":rows}}));
        }
        Ok(())
    }

    /// A new main takes in what it was given.
    async fn take_given(&self, setup: &str, from: ComputerKey, given: &Value) -> Result<(), Error> {
        let mut main = self.0.main.lock().await;
        let Some(catching) = main.catching.as_mut().filter(|catching| {
            catching.setup == setup && given["term"] == catching.term && catching.giver.is_some_and(|(giver, _)| giver == from)
        }) else {
            drop(main);
            return self.given_by_older(setup, from, given).await;
        };
        let term = catching.term;
        let (held, sender) = (setup.to_owned(), kuvo_wire::keys::encode(&from));
        let taking = move |copies: &Self| copies.role() == (Role::Main { setup: held.clone(), term }) && !copies.ready(&held, term);
        let held = setup.to_owned();
        if !given["steps"].is_null() {
            let diffs = diffs_of(&given["steps"])?;
            let took = self.in_turn(move |copies| {
                if !taking(copies) { return Ok(Took::In); }
                files::take_steps(&copies.0.store, &held, &sender, &diffs)
            }).await?;
            if took != Took::In {
                // (Its copy isn't what its check says: all of the giver's.)
                self.send_to(&from, json!({"copyGive":{"setup":setup,"term":term}}));
                return Ok(());
            }
        } else {
            let Some(expected) = catching.answers.get(&from).map(|holds| holds.at) else { return Ok(()) };
            let at = position(&given["has"]).unwrap_or(expected);
            if at < expected {
                return Ok(());
            }
            let (page, of) = (given["page"].as_u64().unwrap_or(0) as usize, given["of"].as_u64().unwrap_or(1) as usize);
            let check = given["check"].as_str().unwrap_or_default().to_owned();
            if check.is_empty() && !catching.answers[&from].check.is_empty() { return Ok(()); }
            let rows = match catching.pages.add(from, &check, at, page, of, rows_of(&given["rows"])?) {
                Ok(Some(rows)) => rows,
                Ok(None) => return Ok(()),
                Err(error) => {
                    // The giver stays in requested. Don't retry it or treat missing rows as a copy.
                    catching.giver = None;
                    catching.refused.insert(from, catching.answers[&from].clone());
                    let reason = format!("{error} If needed, first make the computer with the complete list the main one.");
                    return Err(self.list_limit(io::Error::new(error.kind(), reason)));
                }
            };
            let copy = files::Replica::new(at, rows)?;
            let own = { let held = held.clone(); self.blocking(move |store| files::held(store, &held)).await? };
            if own.is_some_and(|(own, _)| own >= at) {
                catching.receive(copy, check);
            } else {
                // (Further than what it has: that's its copy now, and what it changed later than it waits
                // to be merged.)
                catching.taken.insert(check.clone());
                catching.given = None;
                let mark = Mark { setup: held, main: sender, term: at.0, seq: at.1, check };
                self.in_turn(move |copies| if taking(copies) { files::replace_marked(&copies.0.store, mark, copy.rows) } else { Ok(()) }).await?;
            }
        }
        catching.giver = None;
        self.advance(setup, term, main).await?;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn pages_from_different_copies_at_one_position_never_mix() {
    let mut member = MemberSide::default();
    let key = [1; 32];
    let held = |name: &str| Holds { at: (2, 3), check: name.to_owned() };
    let page = |n| vec![Row::new("usr_you", json!({"number":n}))];
    assert!(member.page(key, held("old"), 1, 2, page(1)).unwrap().is_none());
    assert!(member.page(key, held("new"), 0, 2, page(2)).unwrap().is_none());
    assert_eq!(member.page(key, held("new"), 1, 2, page(3)).unwrap().unwrap(), [page(2), page(3)].concat());
}
