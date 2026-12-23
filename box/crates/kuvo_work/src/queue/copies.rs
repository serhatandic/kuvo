//! The Work Queue on the main computer (#5340): the main keeps every item, and every other computer
//! keeps a read copy of them.
//!
//! - The main counts its changes per term (the setup's epoch while it is the main) and sends each
//!   change straight on (`copy`), saying where it stands now and then (`copyAt`). A member that
//!   isn't where the main is asks (`copyAsk`) and gets the changes it lacks, or the whole queue in
//!   pages, and says what it holds (`copyHeld`).
//! - A write answers once one other computer holds it, waiting up to two seconds (`confirm`); at
//!   once with no other computer online, or none but those still being sent the whole queue.
//!   A computer counts as holding it only once the main knows its copy is of this count: it's asked
//!   where it stands before it's sent anything (`ask_where`).
//! - A computer that takes over as main first asks the others what they hold (`copyState`,
//!   `copyHas`), catches up from each distinct furthest copy (`copyGive`, `copyGiven`), and only then takes
//!   writes. A main that's no longer the main makes its queue its read copy.
//!
//! Writes from other computers reach the main through `items::main_writes`; what waits while the
//! main is away is in `waiting`.

pub(super) mod files;
mod outbox;
pub(super) mod waiting;

use super::store::{Error, Item, Items, Store};
use files::{MainMark, Mark, Row};
use outbox::{Outbox, Post};
use kuvo_peers::{directory::ComputerKey, relay::RelayHandle, setup_lists::Reader};
use kuvo_setup::SetupHandle;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    io,
    sync::Arc,
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

pub(super) const FEATURE: &str = kuvo_peers::WORK_QUEUE_MAIN;
/// How long a write waits for another computer to hold it.
const CONFIRM: Duration = Duration::from_secs(2);
/// How long a new main waits for the others to say what they hold.
const ASKING: Duration = Duration::from_secs(5);
/// How long a new main waits for the furthest copy to arrive.
const GIVING: Duration = Duration::from_secs(30);
/// How long a write waits for a main that's catching up before it's refused.
const SETTLING: Duration = Duration::from_secs(8);
/// How often the main says where it stands, for members that missed a change.
const SAYING: i64 = 60_000;
/// How long a member waits for an answer before asking the main again.
const ASKING_AGAIN: Duration = Duration::from_secs(10);
/// A large snapshot may still be arriving when a member repeats its ask.
/// Do not queue another whole snapshot for the same base until this long after the last went.
const OFFER_AGAIN: Duration = Duration::from_secs(30);
/// A whole queue still not sent after this long is taken as lost (its sending stopped).
const OFFER_LOST: Duration = Duration::from_secs(600);
/// A page of the whole queue, in mail.
const PAGE_BYTES: usize = 2_500_000;
/// Changes the main keeps to send a member that missed a few.
const HISTORY: usize = 200;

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

#[derive(Clone)]
struct Delta {
    seq: u64,
    base: u64,
    rows: Vec<Row>,
    gone: Vec<String>,
}

#[derive(Default)]
struct MainSide {
    /// The term this side counts in, once primed.
    setup: String,
    term: u64,
    seq: u64,
    /// Where this count last began to be sent from: the saved count it went on from, or the position
    /// it renewed the whole copy at or counted past a computer to. One before it gets the whole queue.
    base: u64,
    /// Asked where they stand before anything else was sent to them, and not heard from yet.
    asked: HashSet<ComputerKey>,
    /// The computers whose place in the count is known, each with the position its copy is this
    /// count's from: only from there on does it hold a change it says it holds.
    known: HashMap<ComputerKey, u64>,
    /// The computers whose place was known when the count it went on from was saved: one of them is
    /// at that very position by this count. (Any other there may have been left by an earlier one.)
    trusted: HashSet<ComputerKey>,
    /// One became known that the saved count doesn't name yet.
    unsaved: bool,
    /// Each item as last sent: its hash.
    sent: HashMap<String, String>,
    // The store shares the parsed rows until the files change. An unchanged
    // exchange round need not hash or clone the whole queue. (Not held: the store moves
    // what didn't change into its next list rather than copy it, as long as no one holds this
    // one. Its allocation stays while this does, so its address names it.)
    items: Option<std::sync::Weak<Vec<Arc<Item>>>>,
    history: VecDeque<Delta>,
    full_offers: HashMap<ComputerKey, Offer>,
    said: i64,
    /// The members online when it last said where it stands: one that comes online is told at once.
    heard: HashSet<ComputerKey>,
    catching: Option<CatchUp>,
}

impl MainSide {
    /// Whether a computer that says it's at `at` may not have got there by this count: it's past it,
    /// or, the first time it's heard, where the count began to be sent from or further. (Its first
    /// answer is from before it got any of it: `ask_where`. One before that gets the whole queue, and
    /// one the saved count names is at that position by this count.)
    fn strays(&self, key: &ComputerKey, at: (u64, u64)) -> bool {
        let first = || at.1 > self.base || (at.1 == self.base && !self.trusted.contains(key));
        at.0 == self.term && (at.1 > self.seq || (!self.known.contains_key(key) && first()))
    }

    /// A computer's place is known: it holds this count's changes from `from` on.
    fn learn(&mut self, key: ComputerKey, from: u64) {
        self.known.insert(key, from);
        self.unsaved |= !self.trusted.contains(&key);
    }

    /// The computers the saved count names: at its position, one of them is there by this count.
    fn named(&self) -> Vec<String> {
        let mut named: Vec<_> = self.known.keys().chain(&self.trusted).map(|key| kuvo_wire::keys::encode(key)).collect();
        named.sort();
        named.dedup();
        named
    }

    /// Whether a computer that says it's at `at` holds this count's changes up to there.
    fn holds(&self, key: &ComputerKey, at: (u64, u64)) -> bool {
        at.0 == self.term && at.1 <= self.seq && self.known.get(key).is_some_and(|from| *from <= at.1)
    }
}

/// The whole queue posted to a member that asked from `base`.
struct Offer {
    base: (u64, u64),
    /// Where the queue it was posted stands.
    whole: (u64, u64),
    posted: Instant,
    /// When its last page went.
    sent: Arc<std::sync::OnceLock<Instant>>,
}

impl Offer {
    /// Its pages are still being sent.
    fn sending(&self) -> bool {
        self.sent.get().is_none() && self.posted.elapsed() < OFFER_LOST
    }

    /// An ask from the same place is answered by it: still being sent, or sent a moment ago.
    fn answers(&self, base: (u64, u64)) -> bool {
        self.base == base && (self.sending() || self.sent.get().is_some_and(|sent| sent.elapsed() < OFFER_AGAIN))
    }
}

type CopyDigest = [u8; 32];

struct CatchUp {
    setup: String,
    term: u64,
    started: Instant,
    asked: HashSet<ComputerKey>,
    answers: HashMap<ComputerKey, (u64, u64)>,
    advertised: HashMap<ComputerKey, CopyDigest>,
    verified: HashSet<((u64, u64), CopyDigest)>,
    requested: HashSet<ComputerKey>,
    given: Option<Arc<files::Replica>>,
    // Once discovery ends, retry only the local transition. A failed
    // attempt (including journal recovery) leaves its input intact.
    retry: Option<(Instant, Duration)>,
    giver: Option<(ComputerKey, Instant)>,
    pages: Pages,
}

impl CatchUp {
    fn new(setup: &str, term: u64, asked: impl Iterator<Item = ComputerKey>) -> Self {
        Self {
            term,
            setup: setup.to_owned(),
            retry: None,
            started: Instant::now(),
            asked: asked.collect(),
            answers: HashMap::new(),
            advertised: HashMap::new(),
            verified: HashSet::new(),
            requested: HashSet::new(),
            given: None,
            giver: None,
            pages: Pages::default(),
        }
    }

    fn begin_takeover(&mut self, now: Instant) -> Result<Option<Arc<files::Replica>>, Duration> {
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

    fn answer(&mut self, from: ComputerKey, at: (u64, u64), digest: Option<&str>) {
        self.answers.insert(from, at);
        self.advertised.remove(&from);
        if let Some(bytes) = digest.filter(|value| value.len() == 43).and_then(kuvo_wire::keys::decode_exact::<32>) {
            self.advertised.insert(from, bytes);
        }
    }

    /// An older main could restart its count within a term. Even our own
    /// position can have several different copies. Fetch them one at a time
    /// in a stable order so we only assemble one set of pages at once.
    fn next_giver(&mut self, own: (u64, u64)) -> Option<ComputerKey> {
        let best = self.answers.values().copied().max()?.max(own);
        if best == (0, 0) {
            return None;
        }
        let key = self.answers.iter()
            .filter_map(|(key, at)| {
                let have = self.advertised.get(key).is_some_and(|digest| self.verified.contains(&(*at, *digest)));
                (*at == best && !have && !self.requested.contains(key)).then_some(*key)
            })
            .min()?;
        self.requested.insert(key);
        self.giver = Some((key, Instant::now()));
        self.pages = Pages::default();
        Some(key)
    }

    fn use_local(&mut self, giver: ComputerKey, copy: files::Replica, digest: CopyDigest) -> bool {
        if self.answers.get(&giver) != Some(&copy.at) || self.advertised.get(&giver) != Some(&digest) {
            return false;
        }
        self.receive(giver, copy, digest);
        true
    }

    // Never count a promise or a partial delivery. The giver can change
    // between copyHas and copyGiven, even at the same position.
    fn receive(&mut self, from: ComputerKey, copy: files::Replica, digest: CopyDigest) {
        let at = copy.at;
        self.verified.insert((at, digest));
        self.answers.insert(from, at);
        self.given = Some(Arc::new(match self.given.take() {
            Some(previous) => Arc::unwrap_or_clone(previous).combine(copy),
            None => copy,
        }));
        self.giver = None;
    }
}

#[derive(Default)]
struct Pages {
    of: usize,
    at: (u64, u64),
    got: BTreeMap<usize, Vec<Row>>,
}

impl Pages {
    /// Adds a page of `at`; all of them, once each is in.
    fn add(&mut self, at: (u64, u64), page: usize, of: usize, rows: Vec<Row>) -> Option<Vec<Row>> {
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

#[derive(Default)]
struct MemberSide {
    /// The main we've checked our position with on this connection.
    contacted: Option<ComputerKey>,
    asked: Option<Instant>,
    /// Where the main said it is while an ask was still to be answered. That ask was from before it
    /// moved on, and may bring nothing: where the copy isn't there once the ask's while is over, it
    /// asks again, rather than when the main next says where it is (`SAYING`).
    told: Option<(u64, u64)>,
    merge_sent: Option<Instant>,
    pages: Pages,
}

impl MemberSide {
    /// Whether to ask `main` now, having heard it's at `told`. Not while an ask is still to be
    /// answered: `asks_again` says when.
    fn asks(&mut self, main: ComputerKey, told: Option<(u64, u64)>, now: Instant) -> bool {
        if self.contacted == Some(main) && self.asked.is_some_and(|asked| now.duration_since(asked) < ASKING_AGAIN) {
            self.told = self.told.max(told);
            return false;
        }
        (self.contacted, self.asked, self.told) = (Some(main), Some(now), None);
        true
    }

    /// How long until a copy at `at` asks for what it was told of and hasn't got yet.
    fn asks_again(&self, at: (u64, u64), now: Instant) -> Option<Duration> {
        self.told.filter(|told| at < *told)?;
        Some(self.asked.map_or(Duration::ZERO, |asked| ASKING_AGAIN.saturating_sub(now.duration_since(asked))))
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
    /// What each member said it holds: (term, seq).
    held: watch::Sender<HashMap<ComputerKey, (u64, u64)>>,
}

fn hash(owner: &str, item: &impl serde::Serialize) -> String {
    super::store::fingerprint(owner, item)
}

fn rows_of(value: &Value) -> Result<Vec<Row>, Error> {
    serde_json::from_value(value.clone()).map_err(|error| io::Error::other(error).into())
}

fn position(value: &Value) -> Option<(u64, u64)> {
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
            outbox: Outbox::new(relay),
            lock: Box::new(lock),
            main: Default::default(),
            member: Default::default(),
            held: watch::channel(HashMap::new()).0,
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

    /// Whether this computer is the main and caught up: it takes writes. Where it's the main and
    /// still catching up: the refusal to give.
    pub fn refusal(&self) -> Option<String> {
        let Role::Main { setup, term } = self.role() else {
            return None;
        };
        if self.ready(&setup, term) {
            return None;
        }
        let here = self.0.peers.view().roster.name.clone();
        if files::read_main(&self.0.store).is_some_and(|mark| mark.setup == setup && mark.term == term && mark.ready) {
            return Some(format!("{here} is still recovering the Work Queue. Try again in a moment."));
        }
        Some(format!(
            "{here} has just become the main computer and is catching up on the Work Queue. Try again in a moment."
        ))
    }

    fn ready(&self, setup: &str, term: u64) -> bool {
        !files::transition_pending(&self.0.store).unwrap_or(true) &&
        files::read_main(&self.0.store)
            .is_some_and(|mark| mark.setup == setup && mark.term == term && mark.ready)
    }

    /// Whether its own mark says it took the queue over in this term already.
    fn main_in(&self, setup: &str, term: u64) -> bool {
        files::read_main(&self.0.store).is_some_and(|mark| mark.setup == setup && mark.term == term && mark.ready)
    }

    /// The other computers to send to: in the setup, online, and keeping copies.
    fn online(&self) -> Vec<(ComputerKey, kuvo_wire::keys::Host)> {
        let view = self.0.peers.view();
        if !view.relay_connected {
            return Vec::new();
        }
        let here = view.roster.here;
        view.roster
            .members
            .iter()
            .filter(|member| Some(member.key) != here)
            .filter(|member| !view.away(&member.key) && view.advertises(&member.key, FEATURE))
            .filter_map(|member| Some((member.key, member.host()?)))
            .collect()
    }

    /// Sends `value` after whatever was sent to `to` before, without waiting for it to go.
    fn send(&self, to: kuvo_wire::keys::Host, value: Value) {
        self.0.outbox.post(to, Post::One(value));
    }

    fn host(&self, key: &ComputerKey) -> Option<kuvo_wire::keys::Host> {
        self.0.peers.view().roster.member(key).and_then(|member| member.host())
    }

    fn send_to(&self, key: &ComputerKey, value: Value) {
        if let Some(host) = self.host(key) {
            self.send(host, value);
        }
    }

    /// Its own queue's position, if it's the main of `setup` (or was), else its copy's.
    fn held_position(store: &Store, setup: &str) -> (u64, u64) {
        files::read_main(store)
            .filter(|mark| mark.setup == setup)
            .map(|mark| (mark.term, mark.seq))
            .max(files::read_mark(store).filter(|mark| mark.setup == setup).map(|mark| mark.position()))
            .unwrap_or_default()
    }

    #[track_caller]
    fn lock(&self) -> impl std::future::Future<Output = Result<super::store::QueueLock, Error>> + Send + 'static {
        let (copies, by) = (self.clone(), std::panic::Location::caller());
        async move {
            tokio::task::spawn_blocking(move || (copies.0.lock)(by))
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
        let now = kuvo_store::now_ms();
        match self.role() {
            Role::Alone => {
                self.0.peers.confirm_queue(None);
                self.0.main.lock().await.catching = None;
                Ok(None)
            }
            Role::Main { setup, term } => {
                if !self.ready(&setup, term) {
                    self.0.peers.confirm_queue(None);
                    // Already the main in this term, its journal on disk: a change of its own being
                    // made (one cut short is finished by `upkeep` before a round). It is the main
                    // still, not one taking the queue over again.
                    if self.main_in(&setup, term) {
                        return Ok(Some(now + 500));
                    }
                    return self.catch_up(&setup, term).await;
                }
                self.publish(&setup, term).await?;
                let online = self.online();
                let mut main = self.0.main.lock().await;
                // (Caught up: what it asked while it wasn't is over.)
                main.catching = None;
                let every = now.saturating_sub(main.said) >= SAYING;
                // (One gone offline is told again when it's back.)
                main.heard.retain(|key| online.iter().any(|(each, _)| each == key));
                main.full_offers.retain(|key, _| online.iter().any(|(each, _)| each == key));
                main.asked.retain(|key| online.iter().any(|(each, _)| each == key));
                // Only after the first position exchange. Until then even an
                // equal position can belong to an earlier count of this term.
                use kuvo_peers::setup_lists::QueueRevision;
                let view = self.0.peers.view();
                let revision = QueueRevision {
                    setup: setup.clone(),
                    term: main.term,
                    seq: main.seq,
                    members: online.iter().map(|(key, _)| *key)
                        .filter(|key| main.known.contains_key(key) && view.supports_activity_revisions(key))
                        .collect(),
                };
                let told: Vec<_> = online
                    .into_iter()
                    .filter(|(key, _)| !main.heard.contains(key) || (every && !revision.members.contains(key)))
                    .collect();
                if every {
                    main.said = now;
                }
                self.0.peers.confirm_queue(Some(revision));
                main.heard.extend(told.iter().map(|(key, _)| *key));
                main.asked.extend(told.iter().map(|(key, _)| *key));
                let at = json!({"copyAt":{"setup":setup,"term":main.term,"seq":main.seq}});
                // (Each is asked where it stands too: one further on in this term than the count,
                // which says nothing of it, is counted past, `count_past`. Posted while counted, so
                // no change goes before the question.)
                let state = json!({"copyState":{"setup":setup,"term":term}});
                let next = main.said + SAYING;
                for (_, host) in told {
                    self.send(host.clone(), at.clone());
                    self.send(host, state.clone());
                }
                drop(main);
                Ok(Some(next))
            }
            Role::Member { setup, main } => {
                self.0.peers.confirm_queue(None);
                self.0.main.lock().await.catching = None;
                let (was_main, mark) = self.blocking(|store| Ok((files::checked_main(store)?, files::checked_mark(store)?))).await?;
                let sender = kuvo_wire::keys::encode(&main);
                let drops = |mark: &Mark| mark.setup != setup ||
                    (mark.main != sender && self.0.peers.view().lacks(&main, FEATURE));
                let stepping_down = |mark: &MainMark| mark.setup == setup &&
                    self.0.peers.view().advertises(&main, FEATURE);
                if mark.as_ref().is_some_and(&drops) || was_main.as_ref().is_some_and(&stepping_down) {
                    let mut counting = self.0.main.lock().await;
                    let _guard = self.lock().await?;
                    if self.role() != (Role::Member { setup: setup.clone(), main }) { return Ok(None); }
                    let (was_main, mark) = self.blocking(|store| Ok((files::checked_main(store)?, files::checked_mark(store)?))).await?;
                    if mark.as_ref().is_some_and(drops) {
                        self.blocking(files::remove_copy).await?;
                    }
                    if let Some(was) = was_main.filter(stepping_down) {
                        let mark = Mark { setup: setup.clone(), main: sender.clone(), term: was.term, seq: was.seq };
                        self.blocking(move |store| files::step_down(store, mark)).await?;
                        *counting = MainSide::default();
                    }
                }
                // A quick restart can go unnoticed by the main. Check even a saved copy
                // once on connection, or a missed change waits for the next periodic copyAt.
                let view = self.0.peers.view();
                let sender = kuvo_wire::keys::encode(&main);
                if view.relay_connected && !view.away(&main) && view.advertises(&main, FEATURE) {
                    let held_setup = setup.clone();
                    let pending = self.blocking(move |store| files::pending_merges(store, &held_setup)).await?;
                    let mut member = self.0.member.lock().await;
                    let connecting = member.contacted != Some(main);
                    let send = !pending.is_empty() && member.merge_sent.is_none_or(|sent| sent.elapsed() >= ASKING_AGAIN);
                    if send { member.merge_sent = Some(Instant::now()); }
                    if pending.is_empty() { member.merge_sent = None; }
                    drop(member);
                    let waiting_merges = !pending.is_empty();
                    if send {
                        for page in files::pages(pending, PAGE_BYTES) {
                            self.send_to(&main, json!({"copyMerge":{"setup":setup,"rows":page}}));
                        }
                    }
                    let at = self.blocking(files::checked_mark).await?
                        .filter(|mark| mark.setup == setup && mark.main == sender)
                        .map(|mark| mark.position());
                    let again = self.0.member.lock().await.asks_again(at.unwrap_or_default(), Instant::now());
                    if connecting || at.is_none() || again == Some(Duration::ZERO) { self.ask(&setup, &main, None).await?; }
                    if at.is_none() || waiting_merges {
                        return Ok(Some(kuvo_store::now_ms() + ASKING_AGAIN.as_millis() as i64));
                    }
                    if let Some(wait) = again.filter(|wait| !wait.is_zero()) {
                        return Ok(Some(kuvo_store::now_ms() + wait.as_millis() as i64 + 1));
                    }
                } else {
                    let mut member = self.0.member.lock().await;
                    member.contacted = None;
                    member.asked = None;
                }
                Ok(None)
            }
        }
    }

    /// Asks each of `to` not heard from yet where it stands, before anything of this count is sent
    /// to it: its answer, sent before it takes any of it, tells a copy of this count from one that
    /// an earlier count left at the same position.
    fn ask_where(&self, main: &mut MainSide, to: &[(ComputerKey, kuvo_wire::keys::Host)]) {
        let ask = json!({"copyState":{"setup":main.setup,"term":main.term}});
        for (key, host) in to {
            if !main.known.contains_key(key) && main.asked.insert(*key) {
                self.send(host.clone(), ask.clone());
            }
        }
    }

    /// Publishers serialize on MainSide before taking the writer lock. The
    /// snapshot is immutable. A later edit goes in the next publication.
    async fn checkpoint(
        &self,
        before: u64,
        mark: MainMark,
        rows: HashMap<String, String>,
        known: Vec<String>,
    ) -> Result<(), Error> {
        let copies = self.clone();
        self.blocking(move |store| {
            let expected = MainMark {
                seq: before,
                ..mark.clone()
            };
            files::write_counted(store, &mark, rows, known, Some(&expected), || {
                copies.role()
                    == (Role::Main {
                        setup: mark.setup.clone(),
                        term: mark.term,
                    })
            })
        })
        .await
    }

    async fn snapshot(&self) -> Result<Items, Error> {
        match self.blocking(Store::committed_items).await {
            Err(Error::Transition) => {
                // A simultaneous multi-file write. Wait for its turn and
                // finish any interrupted journal before counting the result.
                drop(self.lock().await?);
                self.blocking(Store::committed_items).await
            }
            result => result,
        }
    }

    /// The main's changes since it last sent: sent on, counted. The count it's at.
    async fn publish(&self, setup: &str, term: u64) -> Result<u64, Error> {
        let mut main = self.0.main.lock().await;
        let mark = self
            .blocking(files::checked_main)
            .await?
            .filter(|mark| mark.setup == setup && mark.term == term && mark.ready)
            .ok_or_else(|| io::Error::from(io::ErrorKind::WouldBlock))?;
        if self.role()
            != (Role::Main {
                setup: setup.into(),
                term,
            })
        {
            return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
        }
        if main.term != term || main.setup != setup || main.seq != mark.seq {
            let seq = mark.seq;
            let counted = self.blocking(move |store| Ok(files::counted(store, &mark))).await?;
            if let Some((sent, named)) = counted {
                // A restart is not a change of authority. Resume counting
                // from the last durable position and publish any writes
                // that happened before the previous process could count them.
                let trusted: HashSet<ComputerKey> = named.iter().filter_map(|key| kuvo_wire::keys::decode_exact::<32>(key)).collect();
                *main = MainSide { setup: setup.into(), term, seq, base: seq, sent, trusted, ..MainSide::default() };
            } else {
                // COMPAT(2027-03-11): The old format has no counted fingerprints; renew its copy
                // once without claiming to know which rows changed.
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                let seq = seq + 1;
                let items = self.snapshot().await?;
                let sent: HashMap<_, _> = items.iter().map(|item| (item.id.clone(), hash(&item.owner, &item.saved))).collect();
                let mark = MainMark { setup: setup.into(), term, seq, ready: true };
                let counted = sent.clone();
                // (No computer is at this position by this count yet.)
                self.checkpoint(seq - 1, mark, counted, Vec::new()).await?;
                *main = MainSide { setup: setup.into(), term, seq, base: seq, sent, items: Some(Arc::downgrade(&items)), ..MainSide::default() };
                let at = json!({"copyAt":{"setup":setup,"term":term,"seq":seq}});
                let online = self.online();
                self.ask_where(&mut main, &online);
                for (_, host) in online {
                    self.send(host, at.clone());
                }
                return Ok(seq);
            }
        }
        let items = self.snapshot().await?;
        if !main.unsaved
            && main
                .items
                .as_ref()
                .is_some_and(|before| std::ptr::eq(before.as_ptr(), Arc::as_ptr(&items)))
        {
            return Ok(main.seq);
        }
        let mut current = HashMap::new();
        let mut changed = Vec::new();
        for item in items.iter() {
            // (Made once for each row as it's kept: a change hashes only what it changed.)
            let hashed = item.digest();
            if main.sent.get(&item.id) != Some(&hashed) {
                changed.push(Row { owner: item.owner.clone(), item: Value::Object((*item.saved).clone()) });
            }
            current.insert(item.id.clone(), hashed);
        }
        let gone: Vec<String> = main.sent.keys().filter(|id| !current.contains_key(*id)).cloned().collect();
        if changed.is_empty() && gone.is_empty() {
            if main.unsaved {
                let mark = MainMark {
                    setup: setup.into(),
                    term,
                    seq: main.seq,
                    ready: true,
                };
                self.checkpoint(main.seq, mark, current, main.named()).await?;
                main.unsaved = false;
            }
            main.items = Some(Arc::downgrade(&items));
            return Ok(main.seq);
        }
        let delta = Delta { seq: main.seq + 1, base: main.seq, rows: changed, gone };
        let mark = MainMark { setup: setup.into(), term, seq: delta.seq, ready: true };
        let (counted, named) = (current.clone(), main.named());
        self.checkpoint(main.seq, mark, counted, named).await?;
        main.unsaved = false;
        main.sent = current;
        main.items = Some(Arc::downgrade(&items));
        main.seq = delta.seq;
        main.history.push_back(delta.clone());
        while main.history.len() > HISTORY {
            main.history.pop_front();
        }
        let value = json!({"copy":{"setup":setup,"term":term,"seq":delta.seq,"base":delta.base,
            "rows":delta.rows,"gone":delta.gone}});
        // (Posted while counted, so each member gets them in order, after any whole queue posted
        // to it before.)
        let value = if outbox::fits(&value) {
            value
        } else {
            // Too big for mail: each member is told where the main is, asks, and gets the whole
            // queue in pages.
            main.history.clear();
            json!({"copyAt":{"setup":setup,"term":term,"seq":main.seq}})
        };
        let online = self.online();
        self.ask_where(&mut main, &online);
        for (_, host) in online {
            self.send(host, value.clone());
        }
        drop(main);
        Ok(delta.seq)
    }

    /// A computer says it's at `at`. Where this count brought it there, its place is known from then
    /// on (`MainSide::known`). Where an earlier count of this term did (an earlier release started
    /// again from 0 as it took the queue over a second time), its rows aren't known to be the main's:
    /// the main counts on past it, so that computer takes its changes again. Its next ask from there
    /// gets the whole queue, and it holds nothing until then. True where it counted past. (Every other
    /// computer before the new position gets the whole queue too, so it's counted past once for all.)
    ///
    /// Only for a main that's caught up: its rows are the ones that count in its term (a copy of this
    /// term is only ever of them), and a computer's own changes are on their way to it apart from its
    /// copy. Taking the queue over, the furthest copy is caught up from as before.
    async fn count_past(&self, setup: &str, term: u64, from: ComputerKey, at: (u64, u64)) -> Result<bool, Error> {
        let mut main = self.0.main.lock().await;
        if main.setup != setup || main.term != term {
            drop(main);
            self.publish(setup, term).await?;
            main = self.0.main.lock().await;
        }
        if main.setup == setup && main.term == term && !main.strays(&from, at) {
            if !main.known.contains_key(&from) {
                let base = main.base;
                main.learn(from, base);
            }
            return Ok(false);
        }
        if self.role() != (Role::Main { setup: setup.into(), term }) || !self.ready(setup, term)
            || main.setup != setup || main.term != term
        {
            return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
        }
        if !main.strays(&from, at) {
            return Ok(false);
        }
        let counted = main.seq;
        let seq = counted.max(at.1) + 1;
        let mark = MainMark { setup: setup.into(), term, seq, ready: true };
        // (Named too: it can be at the new position only by this count. Known only once that's
        // saved: where it can't be, the computer is counted past when it's next heard.)
        let (sent, mut named) = (main.sent.clone(), main.named());
        let key = kuvo_wire::keys::encode(&from);
        if !named.contains(&key) {
            named.push(key);
        }
        self.checkpoint(main.seq, mark, sent, named).await?;
        main.seq = seq;
        main.base = seq;
        main.learn(from, seq);
        main.unsaved = false;
        // (What it kept to send is of the count before: an ask from there gets the whole queue.)
        main.history.clear();
        main.full_offers.clear();
        let said = json!({"copyAt":{"setup":setup,"term":term,"seq":seq}});
        let online = self.online();
        self.ask_where(&mut main, &online);
        for (_, host) in online {
            self.send(host, said.clone());
        }
        drop(main);
        eprintln!("Work Queue: a computer was at {} of this term's changes, not by this main's count (at {counted}); counting on from {seq}.", at.1);
        Ok(true)
    }

    /// Where the main is in its count of changes, once it's sent them on.
    pub async fn main_position(&self) -> Option<(u64, u64)> {
        let Role::Main { setup, term } = self.role() else {
            return None;
        };
        let seq = self.publish(&setup, term).await.ok()?;
        Some((term, seq))
    }

    /// After a write on the main: sent on, and held by one other computer (up to two seconds),
    /// unless none is online.
    pub async fn confirm(&self) {
        let Role::Main { setup, term } = self.role() else {
            return;
        };
        if !self.ready(&setup, term) {
            return;
        }
        let seq = match self.publish(&setup, term).await {
            Ok(seq) => seq,
            Err(error) => {
                eprintln!("Work Queue copy: {error}");
                return;
            }
        };
        let mut online: HashSet<_> = self.online().into_iter().map(|(key, _)| key).collect();
        // (One that's still being sent the whole queue holds the write only once all of it is in:
        // it isn't waited for.)
        let taking: Vec<_> = self.0.main.lock().await.full_offers.iter()
            .filter(|(_, offer)| offer.sending())
            .map(|(key, offer)| (*key, offer.whole))
            .collect();
        let held_now = self.0.held.borrow().clone();
        for (key, whole) in taking {
            if held_now.get(&key).is_none_or(|at| *at < whole) {
                online.remove(&key);
            }
        }
        if online.is_empty() {
            return;
        }
        let mut held = self.0.held.subscribe();
        let _ = tokio::time::timeout(
            CONFIRM,
            held.wait_for(|held| held.iter().any(|(key, at)| online.contains(key) && *at >= (term, seq))),
        )
        .await;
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
            let online = self.online();
            main.catching = Some(CatchUp::new(setup, term, online.iter().map(|(key, _)| *key)));
            let ask = json!({"copyState":{"setup":setup,"term":term,"digest":true}});
            for (_, host) in online {
                self.send(host, ask.clone());
            }
        } else if main.catching.as_ref().is_some_and(|catching| catching.retry.is_some()) {
            return self.commit_takeover(setup, term, main).await;
        }
        // (One that comes online meanwhile is asked too.)
        let newcomers: Vec<_> = self.online().into_iter()
            .filter(|(key, _)| !main.catching.as_ref().is_some_and(|catching| catching.asked.contains(key)))
            .collect();
        if !newcomers.is_empty() {
            let catching = main.catching.as_mut().expect("catching up");
            catching.asked.extend(newcomers.iter().map(|(key, _)| *key));
            let ask = json!({"copyState":{"setup":setup,"term":term,"digest":true}});
            for (_, host) in newcomers {
                self.send(host, ask.clone());
            }
        }
        let catching = main.catching.as_mut().expect("catching up");
        if let Some((giver, since)) = catching.giver {
            if since.elapsed() < GIVING && !self.0.peers.view().away(&giver) {
                return Ok(Some(now + 1_000));
            }
            eprintln!("Work Queue: one of the furthest copies didn't arrive.");
            catching.giver = None;
            catching.pages = Pages::default();
        }
        // (With no one asked yet, it waits the while anyway where it held the queue under another
        // main, and there are others in the setup: they may not be heard yet. One that never held
        // it under another main (the main before the update, or alone) has no one to wait for.)
        let view = self.0.peers.view();
        let others = view.roster.members.iter().any(|member| Some(member.key) != view.roster.here);
        let held_before = self.blocking(|store| Ok(files::read_main(store).is_some() || files::read_mark(store).is_some())).await?;
        let answered = (!others || !held_before || !catching.asked.is_empty())
            && catching.asked.iter().all(|key| catching.answers.contains_key(key));
        if !answered && catching.started.elapsed() < ASKING {
            return Ok(Some(now + 500));
        }
        self.advance(setup, term, main).await
    }

    /// Keep the same turn through selection and commitment. A timer round
    /// cannot finish without the rows just delivered by the last giver.
    async fn advance(
        &self,
        setup: &str,
        term: u64,
        mut main: tokio::sync::MutexGuard<'_, MainSide>,
    ) -> Result<Option<i64>, Error> {
        let held = setup.to_owned();
        let own = self.blocking(move |store| Ok(Self::held_position(store, &held))).await?;
        let catching = main.catching.as_mut().expect("catching up");
        while let Some(giver) = catching.next_giver(own) {
            // Use exactly the rows we verified, even if the local files
            // change while another copy arrives or the disk is repaired.
            if catching.answers[&giver] == own
                && catching.advertised.contains_key(&giver)
                && let Ok((copy, local)) = self.identified_copy(setup).await
                && catching.use_local(giver, copy, local)
            {
                continue;
            }
            self.send_to(&giver, json!({"copyGive":{"setup":setup,"term":term}}));
            return Ok(Some(kuvo_store::now_ms() + 1_000));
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
        let caught_up = match catching.begin_takeover(Instant::now()) {
            Ok(copy) => copy,
            Err(wait) => return Ok(Some(kuvo_store::now_ms() + wait.as_millis() as i64 + 1)),
        };
        let guard = self.lock().await?;
        if self.role() != (Role::Main { setup: setup.into(), term }) { return Ok(None); }
        // (Under the lock, with any journal finished: one that took the queue over in this term
        // already doesn't take it over again.)
        if self.ready(setup, term) {
            main.catching = None;
            return Ok(Some(kuvo_store::now_ms() + 1_000));
        }
        // In a term that had a count, it counts on from the furthest of it anyone holds: its own
        // (as the main, or kept as it stepped down) and what the others said. From 0, a computer
        // further on in the count would take none of its changes.
        let heard = catching.answers.values().filter(|at| at.0 == term).map(|at| at.1).max().unwrap_or(0);
        let held = setup.to_owned();
        let seq = self.blocking(move |store| {
            let main = files::checked_main(store)?.filter(|mark| mark.setup == held && mark.term == term).map(|mark| mark.seq);
            let copy = files::checked_mark(store)?.filter(|mark| mark.setup == held && mark.term == term).map(|mark| mark.seq);
            Ok(main.max(copy).unwrap_or(0))
        }).await?.max(heard);
        let mark = MainMark { setup: setup.into(), term, seq, ready: true };
        self.blocking(move |store| files::take_over(store, &mark, caught_up.as_deref().cloned())).await?;
        main.catching = None;
        // (Primed afresh: every member is told the new term, and asks for the whole queue.)
        main.term = 0;
        drop(main);
        drop(guard);
        self.publish(setup, term).await?;
        Ok(Some(kuvo_store::now_ms() + 1_000))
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
        let field = |name: &str| queue.get(name).filter(|value| value["setup"] == setup.as_str());
        let sender = kuvo_wire::keys::encode(&from);
        let from_main = matches!(&role, Role::Member { main, .. } if *main == from);
        if let Some(copy) = field("copy").filter(|_| from_main) {
            self.take_copy(&setup, &sender, copy).await?;
        } else if let Some(at) = field("copyAt").filter(|_| from_main) {
            // A matching position needs no response. Still report an
            // unexpectedly higher count, including a previous main's mark.
            if at["check"] == true && let Some((term, seq)) = position(at) {
                let held = setup.clone();
                let (other, count) = self.blocking(move |store| Ok(Self::held_position(store, &held))).await?;
                if other == term && count > seq {
                    self.send_to(&from, json!({"copyHas":{
                        "setup":setup,"term":term,"has":{"term":other,"seq":count}
                    }}));
                }
            }
            let mark = self.blocking(|store| Ok(files::read_mark(store))).await?;
            if mark.is_none_or(|mark| mark.setup != setup || mark.main != sender || position(at).is_some_and(|at| mark.position() < at)) {
                self.ask(&setup, &from, position(at)).await?;
            }
        } else if let Some(ask) = field("copyAsk") {
            if let Role::Main { term, .. } = role
                && self.ready(&setup, term)
            {
                if let Some(at) = position(ask) {
                    self.count_past(&setup, term, from, at).await?;
                }
                self.answer_ask(&setup, term, from, ask).await?;
            }
        } else if let Some(held) = field("copyHeld") {
            if let Some(at) = position(held)
                && let Role::Main { term, .. } = role
            {
                // (A position this main's count didn't bring it to isn't one of its changes held:
                // it's of a count started again. It counts past it, and that computer asks for the
                // queue.)
                if self.main_in(&setup, term) && self.count_past(&setup, term, from, at).await? {
                    return Ok(true);
                }
                let holds = self.0.main.lock().await.holds(&from, at);
                if holds {
                    self.held_now(from, at);
                }
            }
        } else if let Some(asked) = field("copyState") {
            // (Any computer of the setup may ask: one taking over may be known as the main here a
            // little after it asks.)
            // Ordinary count checks stay cheap. If the snapshot cannot
            // be read, still report the position without claiming equality.
            let mut reply = json!({"setup":setup,"term":asked["term"]});
            let at = if asked["digest"] == true && let Ok((copy, digest)) = self.identified_copy(&setup).await {
                reply["digest"] = json!(kuvo_wire::keys::encode(&digest));
                copy.at
            } else {
                let held = setup.clone();
                self.blocking(move |store| Ok(Self::held_position(store, &held))).await?
            };
            reply["has"] = json!({"term":at.0,"seq":at.1});
            self.send_to(&from, json!({"copyHas":reply}));
        } else if let Some(has) = field("copyHas") {
            let mut main = self.0.main.lock().await;
            if let Some(catching) = main.catching.as_mut().filter(|catching| {
                catching.setup == setup && has["term"] == catching.term && catching.retry.is_none()
            })
                && let Some(at) = position(&has["has"])
            {
                catching.answer(from, at, has["digest"].as_str());
            } else if let Role::Main { term, .. } = role
                && has["term"] == term
                && let Some(at) = position(&has["has"])
            {
                drop(main);
                // (Also while a change of its own is being made: the answer comes once.)
                if self.main_in(&setup, term) {
                    self.count_past(&setup, term, from, at).await?;
                }
            }
        } else if let Some(merge) = field("copyMerge") {
            // (A computer that held the queue under an earlier main gives what it changed later.)
            // A local edit may own the journal. Let the merge take
            // its turn behind that edit and check readiness under lock.
            if let Role::Main { term, .. } = role
                && self.main_in(&setup, term)
            {
                let rows = rows_of(&merge["rows"])?;
                let retired = if !rows.is_empty() {
                    let _guard = self.lock().await?;
                    if self.role() != (Role::Main { setup: setup.clone(), term }) || !self.ready(&setup, term) {
                        return Ok(true);
                    }
                    self.blocking(move |store| files::merge_own(store, rows)).await?
                } else { Vec::new() };
                self.publish(&setup, term).await?;
                if !retired.is_empty() {
                    self.send_to(&from, json!({"copyMerged":{"setup":setup,"retired":retired}}));
                }
            }
        } else if let Some(merged) = field("copyMerged").filter(|_| from_main) {
            let retired: Vec<files::RetiredMerge> = serde_json::from_value(merged["retired"].clone()).map_err(io::Error::other)?;
            let _guard = self.lock().await?;
            if self.role() == (Role::Member { setup: setup.clone(), main: from }) {
                self.blocking(move |store| files::retire_merges(store, &setup, &retired)).await?;
            }
        } else if let Some(asked) = field("copyGive") {
            self.give(&setup, &from, &asked["term"]).await?;
        } else if let Some(given) = field("copyGiven") {
            let mut main = self.0.main.lock().await;
            let Some(catching) = main.catching.as_mut().filter(|catching| {
                catching.setup == setup && given["term"] == catching.term && catching.giver.is_some_and(|(giver, _)| giver == from)
            }) else {
                return Ok(true);
            };
            // A whole copy without its own position follows the giver's
            // copyHas. Keep the older single-page reply usable too.
            let Some(&expected) = catching.answers.get(&from) else { return Ok(true) };
            let at = position(&given["has"]).unwrap_or(expected);
            if at < expected {
                return Ok(true);
            }
            let (page, of) = (given["page"].as_u64().unwrap_or(0) as usize, given["of"].as_u64().unwrap_or(1) as usize);
            if let Some(rows) = catching.pages.add(at, page, of, rows_of(&given["rows"])?) {
                let term = catching.term;
                let (copy, digest) = self.blocking(move |_| files::Replica::new(at, rows)?.identified()).await?;
                catching.receive(from, copy, digest);
                self.advance(&setup, term, main).await?;
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    async fn ask(&self, setup: &str, main: &ComputerKey, told: Option<(u64, u64)>) -> Result<(), Error> {
        if !self.0.member.lock().await.asks(*main, told, Instant::now()) {
            return Ok(());
        }
        let sender = kuvo_wire::keys::encode(main);
        let at = self.blocking(|store| Ok(files::read_mark(store))).await?
            .filter(|mark| mark.setup == setup && mark.main == sender)
            .map_or((0, 0), |mark| mark.position());
        self.send_to(main, json!({"copyAsk":{"setup":setup,"term":at.0,"seq":at.1}}));
        Ok(())
    }

    fn held(&self, setup: &str, main: &ComputerKey, at: (u64, u64)) {
        self.send_to(main, json!({"copyHeld":{"setup":setup,"term":at.0,"seq":at.1}}));
    }

    /// A member takes the main's change, or a page of its whole queue.
    async fn take_copy(&self, setup: &str, sender: &str, copy: &Value) -> Result<(), Error> {
        let Some(at) = position(copy) else {
            return Ok(());
        };
        let main = kuvo_wire::keys::decode_exact::<32>(sender).expect("the main's key");
        if self.role() != (Role::Member { setup: setup.into(), main }) { return Ok(()); }
        // A member can be idle and still receive retries of a change
        // already on disk, or a delta beyond a gap. Acknowledge or ask
        // again from the durable position without opening the queue.
        // Recovery and step-down must still run under the lock.
        let base = copy["base"].as_u64();
        let page = copy["page"].as_u64().zip(copy["of"].as_u64());
        let (was_main, kept, pending) = self.blocking(|store| {
            Ok((files::checked_main(store)?, files::checked_mark(store)?, files::transition_pending(store)?))
        }).await?;
        if !pending && !was_main.is_some_and(|mark| mark.setup == setup) {
            let kept = kept.filter(|mark| mark.setup == setup && mark.main == sender);
            if let Some(mark) = kept.as_ref().filter(|mark| mark.position() >= at) {
                self.held(setup, &main, mark.position());
                return Ok(());
            }
            if page.is_none() && kept.is_none_or(|mark| mark.term != at.0 || Some(mark.seq) != base) {
                self.ask(setup, &main, Some(at)).await?;
                return Ok(());
            }
        }
        // A page in transit changes no local file. Only the completed
        // snapshot or a delta needs the writer lock.
        enum Delivery {
            Whole(Vec<Row>),
            Delta(Vec<Row>, Vec<String>),
        }
        let delivery = if let Some((page, of)) = page {
            let mut member = self.0.member.lock().await;
            let Some(rows) = member.pages.add(at, page as usize, of as usize, rows_of(&copy["rows"])?) else {
                return Ok(());
            };
            member.asked = None;
            Delivery::Whole(rows)
        } else {
            let gone = serde_json::from_value(copy["gone"].clone()).map_err(io::Error::other)?;
            Delivery::Delta(rows_of(&copy["rows"])?, gone)
        };

        // One blocking job owns the lock for the entire commit, even if
        // the subscriber is cancelled. Revalidate after waiting our turn.
        let mark = Mark {
            setup: setup.into(),
            main: sender.into(),
            term: at.0,
            seq: at.1,
        };
        let copies = self.clone();
        let role = Role::Member {
            setup: setup.into(),
            main,
        };
        let held = self
            .blocking(move |store| {
                // Read what changed outside the lock. apply_marked reads whose queue each
                // item is in under it, even if this copy changed while waiting.
                if matches!(delivery, Delivery::Delta(..)) && !files::transition_pending(store)? {
                    let _ = store.copy_items();
                }
                let _guard = (copies.0.lock)(std::panic::Location::caller())?;
                if copies.role() != role {
                    return Ok(None);
                }
                if let Some(was) = files::checked_main(store)?.filter(|was| was.setup == mark.setup) {
                    files::step_down(
                        store,
                        Mark {
                            term: was.term,
                            seq: was.seq,
                            ..mark.clone()
                        },
                    )?;
                }
                let kept = files::checked_mark(store)?.filter(|kept| kept.setup == mark.setup);
                let current = kept.as_ref().filter(|kept| kept.main == mark.main);
                if let Some(kept) = current.filter(|kept| kept.position() >= at) {
                    return Ok(Some(kept.position()));
                }
                match delivery {
                    Delivery::Whole(rows) => {
                        files::replace_marked(store, mark, rows)?;
                    }
                    Delivery::Delta(rows, gone) => {
                        if current.is_none_or(|kept| kept.term != at.0 || Some(kept.seq) != base) {
                            return Ok(None);
                        }
                        files::apply_marked(store, mark, rows, &gone)?;
                    }
                }
                Ok(Some(at))
            })
            .await?;
        if self.role()
            == (Role::Member {
                setup: setup.into(),
                main,
            })
        {
            match held {
                Some(at) => self.held(setup, &main, at),
                None => self.ask(setup, &main, Some(at)).await?,
            }
        }
        Ok(())
    }

    /// The main answers a member that isn't where it is: the changes it lacks, or the whole queue.
    /// Either is posted while counted, so what's counted later goes after it; nothing waits for
    /// the mail to go.
    async fn answer_ask(&self, setup: &str, term: u64, from: ComputerKey, ask: &Value) -> Result<(), Error> {
        self.publish(setup, term).await?;
        let mut main = self.0.main.lock().await;
        if self.role() != (Role::Main { setup: setup.into(), term }) || !self.ready(setup, term)
            || main.setup != setup || main.term != term
        {
            return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
        }
        let Some(to) = self.host(&from) else {
            return Ok(());
        };
        let at = position(ask).unwrap_or_default();
        if at == (term, main.seq) {
            let holds = main.holds(&from, at);
            drop(main);
            if holds {
                self.held_now(from, at);
            }
            self.send(to, json!({"copyAt":{"setup":setup,"term":term,"seq":at.1}}));
            return Ok(());
        }
        let since: Option<Vec<Delta>> = (at.0 == term)
            .then(|| {
                let first = main.history.front()?;
                (first.base <= at.1 && at.1 <= main.seq)
                    .then(|| main.history.iter().filter(|delta| delta.base >= at.1).cloned().collect())
            })
            .flatten();
        if let Some(deltas) = since {
            for delta in deltas {
                self.send(to.clone(), json!({"copy":{"setup":setup,"term":term,"seq":delta.seq,
                    "base":delta.base,"rows":delta.rows,"gone":delta.gone}}));
            }
            return Ok(());
        }
        if main.full_offers.get(&from).is_some_and(|offer| offer.answers(at)) {
            return Ok(());
        }
        // (The queue as `publish` last read and counted it: the rows at this position, exactly.
        // Once the store has moved on from it, the next `publish` counts the new one.)
        let Some(items) = main.items.as_ref().and_then(std::sync::Weak::upgrade) else {
            return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
        };
        let seq = main.seq;
        let sent = Arc::new(std::sync::OnceLock::new());
        self.0.outbox.post(to, Post::Whole { setup: setup.into(), term, seq, items, sent: sent.clone() });
        main.full_offers.insert(from, Offer { base: at, whole: (term, seq), posted: Instant::now(), sent });
        Ok(())
    }

    fn held_now(&self, from: ComputerKey, at: (u64, u64)) {
        self.0.held.send_modify(|held| {
            let before = held.entry(from).or_default();
            *before = (*before).max(at);
        });
    }

    async fn held_copy(&self, setup: &str) -> Result<files::Replica, Error> {
        let held = setup.to_owned();
        let _guard = self.lock().await?;
        self.blocking(move |store| files::Replica::held(store, &held)).await
    }

    async fn identified_copy(&self, setup: &str) -> Result<(files::Replica, CopyDigest), Error> {
        let copy = self.held_copy(setup).await?;
        self.blocking(move |_| copy.identified()).await
    }

    /// A member gives a new main all it holds: its queue if it was the main, else its copy.
    async fn give(&self, setup: &str, to: &ComputerKey, term: &Value) -> Result<(), Error> {
        let files::Replica { at, rows } = self.held_copy(setup).await?;
        let pages = files::pages(rows, PAGE_BYTES);
        let of = pages.len();
        for (page, rows) in pages.into_iter().enumerate() {
            self.send_to(to, json!({"copyGiven":{"setup":setup,"term":term,"has":{"term":at.0,"seq":at.1},
                "page":page,"of":of,"rows":rows}}));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A main that went on from 7 of term 3 and has counted one change since: a computer found at 8 as
    /// it's first heard was left there by an earlier count, as may be one at 7 the saved count doesn't
    /// name. They hold nothing until they have the whole queue.
    #[test]
    fn only_a_copy_this_count_brought_there_holds_its_changes() {
        let (followed, stuck, behind, unnamed) = ([1; 32], [2; 32], [3; 32], [4; 32]);
        let trusted = HashSet::from([followed, stuck]);
        let mut main = MainSide { setup: "lab".into(), term: 3, seq: 8, base: 7, trusted, ..MainSide::default() };
        assert!(!main.holds(&followed, (3, 8)), "not heard from yet");
        // One that was with the main, and one a term behind, then take the change.
        for (key, at) in [(followed, (3, 7)), (behind, (2, 40))] {
            assert!(!main.strays(&key, at));
            main.learn(key, 7);
            assert!(!main.strays(&key, (3, 8)));
            assert!(main.holds(&key, (3, 8)));
        }
        assert!(!main.holds(&behind, (2, 40)), "another term's changes");
        // One already at the main's next count: counted past, to 9.
        assert!(main.strays(&stuck, (3, 8)));
        assert!(main.strays(&unnamed, (3, 7)), "the saved count doesn't name it");
        (main.seq, main.base) = (9, 9);
        main.learn(stuck, 9);
        // The other one is before the new count: it gets the whole queue without counting past again.
        assert!(!main.strays(&unnamed, (3, 7)));
        main.learn(unnamed, 9);
        assert!(!main.holds(&unnamed, (3, 8)));
        assert!(main.holds(&unnamed, (3, 9)));
        assert!(!main.holds(&stuck, (3, 8)), "what it said before it had the whole queue");
        assert!(main.holds(&stuck, (3, 9)));
        assert!(main.strays(&followed, (3, 10)), "past the count");
        assert!(!main.holds(&followed, (3, 10)));
    }

    /// The main moves on just after a member asked it: what it says then isn't lost, though that ask
    /// is still to be answered.
    #[test]
    fn a_member_told_of_more_while_it_waits_for_an_answer_asks_again() {
        let main = [1; 32];
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let mut member = MemberSide::default();
        assert!(member.asks(main, None, start), "as it connects");
        assert_eq!(member.asks_again((3, 7), after(1)), None, "told of nothing more");
        assert!(!member.asks(main, Some((3, 9)), after(2)));
        assert!(!member.asks(main, Some((3, 8)), after(3)));
        // Where it has that by then, there's nothing to ask.
        assert_eq!(member.asks_again((3, 9), after(4)), None);
        assert_eq!(member.asks_again((3, 8), after(4)), Some(Duration::from_secs(6)));
        assert_eq!(member.asks_again((3, 8), after(10)), Some(Duration::ZERO));
        assert!(member.asks(main, None, after(10)));
        assert_eq!(member.asks_again((3, 8), after(11)), None, "asked once for what it was told");
    }

    fn rows(title: &str) -> Vec<Row> {
        vec![Row { owner: "usr_you".into(), item: json!({"id":format!("wqi_{}", title.repeat(20)),"title":title}) }]
    }

    #[test]
    fn a_whole_queue_is_taken_once_every_page_of_one_position_is_in() {
        let mut pages = Pages::default();
        assert!(pages.add((1, 4), 1, 2, rows("b")).is_none(), "half of it");
        // (A page of another position starts again: what was in is of an older whole.)
        assert!(pages.add((1, 5), 0, 2, rows("a")).is_none());
        assert!(pages.add((1, 5), 0, 2, rows("a")).is_none(), "the same page twice is one");
        let whole = pages.add((1, 5), 1, 2, rows("c")).expect("every page in");
        let titles: Vec<_> = whole.iter().map(|row| row.item["title"].as_str().unwrap()).collect();
        assert_eq!(titles, ["a", "c"]);
        assert!(pages.add((1, 5), 7, 2, rows("d")).is_none(), "a page past the last isn't taken");
    }
}
