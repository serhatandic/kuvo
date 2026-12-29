//! Owner routing and authenticated peer forwarding for session effects.
//! The engine owns request bodies and its durable submission receipts.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_util::{Stream, StreamExt};
use kuvo_wire::{
    json::ordinary,
    keys::{decode_exact, encode},
    mail::Envelope,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::{
    devices::Devices,
    directory::{ComputerKey, Member, RecordScope},
    parts::work_queue_mails,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View},
};

mod earlier;
mod presence;
mod held;
pub(crate) use held::CHECK as CHECK_HELD;
mod wake_delay;

const MAX_SCOPED_BODY: usize = 128 * 1024;
const MAX_ADDRESSED_BODY: usize = 5 * 1024 * 1024;

/// The accepted setup actor supplies its view separately from peer reach.
/// A cached grant at a member may need a fresh verification after restart.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SetupState {
    pub id: Option<String>,
    pub replacements: BTreeMap<ComputerKey, ComputerKey>,
    pub grants_current: bool,
    pub grants_disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerOwner {
    pub key: Option<ComputerKey>,
    pub name: String,
    pub local: bool,
    pub reachable: bool,
    pub features: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Scope {
    pub setup: Option<String>,
    pub here: Option<ComputerKey>,
    pub owner: Option<PeerOwner>,
    pub(crate) letter_home: Option<(ComputerKey, Option<crate::reach::Millis>)>,
    /// Letters can follow the confirmed destination even while cleanup fences the source.
    pub(crate) letter_held: bool,
    pub receipt_issuer: Option<ComputerKey>,
    pub held: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairingState {
    Allowed,
    Revoked,
    Checking,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admission {
    Allowed,
    OwnerChanged,
    Revoked,
    Checking,
    /// This computer has only just started, and doesn't know yet whether the conversation is one
    /// of its own: its list of them is still the one it kept, older than what came since. Asked
    /// again in a moment. (For as long as its coding agents' conversations can't be read: until
    /// then it can't say, and the message waits rather than being dropped.)
    Listing,
}

#[derive(Clone)]
pub struct Handle {
    reader: Reader,
    devices: Devices,
    relay: Option<RelayHandle>,
    accepted: Arc<dyn Fn() -> SetupState + Send + Sync>,
    setup_changes: Option<Arc<dyn Fn() -> SetupChanges + Send + Sync>>,
    custody: Option<Arc<dyn Custody>>,
    rental_peer: Option<Arc<dyn Fn(&str, &ComputerKey) -> bool + Send + Sync>>,
    /// A rented computer whose plan ended: it isn't woken (its plan's banner says where it stands).
    rental_ended: Option<Arc<dyn Fn(&str, &ComputerKey) -> bool + Send + Sync>>,
    receive_custody: bool,
    held: Arc<held::Book>,
    probes: Arc<presence::Probes>,
    newest: Arc<Mutex<BTreeMap<ComputerKey, u64>>>,
}

/// Every reader of this computer's lists shares them (`Reader::wake_status`).
pub(crate) type Wakes = Arc<Mutex<BTreeMap<ComputerKey, Wake>>>;

#[derive(Clone)]
pub(crate) struct Wake {
    began: tokio::time::Instant,
    at: i64,
    last_heard: Option<i64>,
    joined: u64,
    // Shared from before the broker request starts, including while it is in flight.
    accepted: tokio::sync::watch::Receiver<Option<bool>>,
}

#[derive(Clone, Copy)]
enum Demand {
    Join,
    Direct,
    Queued { newest: u64 },
}

impl Wake {
    fn answered(&self, heard: Option<i64>) -> bool {
        heard != self.last_heard && heard.is_some_and(|at| at >= self.at)
    }

    fn refused(&self) -> bool {
        *self.accepted.borrow() == Some(false) || self.began.elapsed() >= WakeStatus::WORK_WAITS
    }

    async fn accepted(mut self) -> bool {
        self.accepted.wait_for(Option::is_some).await.is_ok_and(|answer| *answer == Some(true))
    }
}

/// A refusal before sending any part of the work. A new user attempt is safe.
#[derive(Debug, thiserror::Error)]
#[error("Couldn’t wake {0}.")]
pub struct WakeFailed(String);

impl std::convert::From<WakeFailed> for kuvo_server::Refusal {
    fn from(error: WakeFailed) -> Self {
        Self::json(http::StatusCode::SERVICE_UNAVAILABLE,
            json!({"reason":"wakeFailed", "message":error.to_string()}))
    }
}

/// A rented computer being woken where the user acted: its first seconds, then slower than usual,
/// then given up on (it can be tried again). Its words are said where the user opened or sent
/// something; the Computers row says only [`WakeStatus::ROW`] meanwhile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeStatus {
    Starting,
    Delayed,
    Retry,
}
impl Reader {
    /// How the waking of a rented computer goes; none where none was asked for, or it's over.
    pub(crate) fn wake_status(&self, peer: ComputerKey) -> Option<WakeStatus> {
        let view = self.view();
        let wake = self.wakes.lock().unwrap().get(&peer)?.clone();
        // A guest announces its services once their receivers are listening.
        // Earlier setup traffic proves only that its relay has connected.
        let id = encode(&peer);
        let heard = view.confirmed_announcement(&id).and_then(|said| said.received_at);
        if wake.answered(heard) && (view.away(&peer) ||
            (view.work_admitted(&id) && self.work_announced_to(&peer)))
        {
            // Keep this attempt available to a caller waiting for a later
            // capability. The next spell of sleep replaces it.
            return None;
        }
        if wake.refused() {
            return Some(WakeStatus::Retry);
        }
        Some(WakeStatus::after(wake.began.elapsed()))
    }
}

impl WakeStatus {
    /// How long work sent to a rented computer on standby waits for it to wake and answer.
    pub const WORK_WAITS: Duration = kuvo_os::rental::WORK_WAITS;
    /// After this long a wake is said to be taking longer than usual.
    pub const DELAYED_AFTER: Duration = Duration::from_secs(15);
    /// After this long it's given up on, and can be tried again.
    pub const RETRY_AFTER: Duration = Self::WORK_WAITS;
    /// The Computers row's quiet word while it wakes.
    pub const ROW: &'static str = "Waking…";
    /// The label of the way to try again, once it's given up on.
    pub const TRY_AGAIN: &'static str = "Try Again";

    pub fn after(elapsed: Duration) -> Self {
        if elapsed < Self::DELAYED_AFTER {
            Self::Starting
        } else if elapsed < Self::RETRY_AFTER {
            Self::Delayed
        } else {
            Self::Retry
        }
    }

    /// Its state and the words said where the user acted, naming the computer (`name`).
    pub fn words(self, name: &str) -> (&'static str, String) {
        match self {
            Self::Starting => ("starting", format!("Waking {name}…")),
            Self::Delayed => ("delayed", "Taking longer than usual…".into()),
            Self::Retry => ("retry", format!("Couldn’t wake {name}")),
        }
    }

    /// What a page says of it: `{state, message}`, and `retry` (its label) once given up on.
    pub fn said(self, name: &str) -> serde_json::Value {
        let (state, message) = self.words(name);
        let mut said = serde_json::json!({"state": state, "message": message});
        if self == Self::Retry {
            said["retry"] = Self::TRY_AGAIN.into();
        }
        said
    }
}

/// The setup's signing identity is kept by kuvo_setup. This port carries only the already
/// durable owner request; the relay's custody receipt is not an owner delivery receipt.
pub type CustodyFuture<'a, T> = Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustodyStatus {
    Held(tokio::time::Instant),
    Refused,
    Unknown,
}
/// Upload and wake are separate results. A refused broker request leaves
/// the encrypted draft in custody until the original cutoff.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HoldWake { Accepted, Refused, Pending, Unavailable, Duplicate }

/// Only a decision opened from the recipient can settle a send. A
/// released row by itself says nothing about what the owner decided.
pub enum CustodyReceipt {
    Missing,
    Held(tokio::time::Instant),
    Taken(Option<Reply>),
    Unavailable,
    Unsupported,
}

pub trait Custody: Send + Sync {
    fn receipt<'a>(&'a self, _peer: ComputerKey, _request: &'a Request) -> CustodyFuture<'a, CustodyReceipt> {
        Box::pin(async { CustodyReceipt::Unsupported })
    }
    fn acknowledge<'a>(&'a self, peer: ComputerKey, request: &'a Request, _reply: &'a Reply) -> CustodyFuture<'a, ()> {
        self.ack(peer, &request.operation)
    }
    fn hold<'a>(
        &'a self,
        peer: ComputerKey,
        request: &'a Request,
        wake: bool,
    ) -> CustodyFuture<'a, (CustodyStatus, HoldWake)>;
    /// The first of what's held for this computer, or that nothing is.
    fn take(&self) -> CustodyFuture<'_, Result<Option<(ComputerKey, Request)>, Error>>;
    fn ack<'a>(&'a self, peer: ComputerKey, operation: &'a str) -> CustodyFuture<'a, ()>;
    fn wake(&self, _peer: ComputerKey) -> CustodyFuture<'_, bool> {
        Box::pin(async { false })
    }
}

type SetupChanges = Pin<Box<dyn Stream<Item = ()> + Send>>;

async fn next_setup_change(changes: &mut Option<SetupChanges>) {
    match changes {
        Some(events) => {
            if events.next().await.is_none() {
                *changes = None;
            }
        }
        None => std::future::pending().await,
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub setup: String,
    pub session: String,
    pub operation: String,
    pub submitter: Submitter,
    pub action: Action,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Submitter {
    Computer,
    Paired {
        #[serde(with = "key_text")]
        key: ComputerKey,
        pairing: String,
    },
    Ssh {
        #[serde(with = "key_text")]
        key: ComputerKey,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Action {
    Submit {
        draft: Value,
    },
    Outcome {
        #[serde(with = "key_text")]
        issuer: ComputerKey,
        query: Value,
    },
    Deliver {
        message: Value,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Reply {
    pub status: u16,
    pub body: Value,
}

pub struct Incoming {
    peer: ComputerKey,
    request: Request,
    /// How it came: an owner request (its nonce), or the earlier Kuvo's held message.
    from: From,
}

enum From {
    Request {
        nonce: String,
    },
    Custody,
    /// `replay_only`: sent only to settle it, its submitter's access taken back there.
    Earlier {
        kind: earlier::Kind,
        replay_only: bool,
    },
}

impl Incoming {
    pub fn peer(&self) -> ComputerKey {
        self.peer
    }
    pub fn request(&self) -> &Request {
        &self.request
    }
    /// Whether its answer names the scoped submission's digest (the earlier Kuvo's receipt does).
    pub fn is_custody(&self) -> bool {
        matches!(self.from, From::Custody)
    }
    pub fn wants_digest(&self) -> bool {
        matches!(
            self.from,
            From::Earlier {
                kind: earlier::Kind::Submission,
                ..
            }
        )
    }
}

pub struct IncomingRequests {
    handle: Handle,
    events: broadcast::Receiver<Arc<RelayEvent>>,
    /// When to ask the relay for what it holds for this computer.
    ask_held: tokio::time::Instant,
    /// A take covers every notice already received when it started.
    last_take: Option<tokio::time::Instant>,
}

/// Tells a rented computer that a message is held for it.
pub(crate) const TELLS_HELD: &str = "line.custody-told";
/// How often a rented computer asks while something may be held for it, or while one of the others
/// wouldn't tell it so.
const ASK_HELD: Duration = Duration::from_secs(5);
/// And otherwise, for a word that was lost: it asks as it connects and as it's told.
const ASK_HELD_ANYWAY: Duration = Duration::from_secs(60);
const TELL_HELD_FOR: Duration = Duration::from_secs(120);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The relay isn’t connected.")]
    Offline,
    #[error("That computer isn’t one of yours.")]
    UnknownPeer,
    #[error("The accepted setup changed.")]
    SetupChanged,
    #[error("The owner request is invalid.")]
    Invalid,
    #[error("The owner message exceeds the relay limit.")]
    TooLarge,
    #[error("The other computer didn’t answer in time.")]
    Timeout,
    #[error("The other computer isn’t reachable.")]
    Unreachable,
    #[error("The other computer went away before it answered.")]
    Gone,
    #[error("The other computer needs the update before it can take this.")]
    NeedsUpdate,
    #[error("Checking ownership: {0}")]
    Storage(#[from] io::Error),
    #[error(transparent)]
    Relay(#[from] crate::relay::Error),
}

/// A request to another computer that got no answer, by whether any of it left here.
#[derive(Debug, thiserror::Error)]
pub enum Failed {
    /// Stopped here, before any of it was handed on: none of it is on that computer.
    #[error(transparent)]
    Unsent(Error),
    /// Handed on, and no answer came (none in time, or that computer or the relay went away
    /// before one did): it may have arrived, and only that computer can say.
    #[error(transparent)]
    Unanswered(Error),
    #[error("The relay holds this operation while the computer wakes.")]
    Custody(tokio::time::Instant),
}

/// The answer a request sent waits for.
enum Awaited {
    /// An earlier Kuvo's receipt of what it was given.
    Receipt {
        kind: earlier::Kind,
        request: Request,
    },
    /// The reply to this packet, from the computer it went to, addressed `here`.
    Reply {
        packet: RequestPacket,
        here: ComputerKey,
    },
}

#[derive(Deserialize, Serialize)]
struct RequestPacket {
    nonce: String,
    #[serde(with = "key_text")]
    to: ComputerKey,
    request: Request,
}

#[derive(Deserialize, Serialize)]
struct ReplyPacket {
    nonce: String,
    #[serde(with = "key_text")]
    to: ComputerKey,
    setup: String,
    operation: String,
    reply: Reply,
}

impl Handle {
    pub fn delivery_waiting(&self, newest: BTreeMap<ComputerKey, u64>) {
        *self.newest.lock().unwrap() = newest;
    }

    fn newest_send(&self, peer: &ComputerKey) -> u64 {
        self.newest.lock().unwrap().get(peer).copied().unwrap_or(0)
    }

    pub fn delivery_pending(&self, pending: bool) {
        if let Some(relay) = &self.relay {
            relay.delivery_pending(pending);
        }
    }
    pub fn read_excluded(&self) -> BTreeSet<String> {
        self.reader.view().read_excluded()
    }

    pub fn changes(&self) -> impl futures_util::Stream<Item = ()> + Send + 'static {
        let handle = self.clone();
        let changes = handle.setup_changes.as_ref().map(|subscribe| subscribe());
        let connection = handle.relay.as_ref().and_then(RelayHandle::subscribe);
        let view = handle.reader.view();
        let members = handle.members();
        let setup = (handle.accepted)();
        futures_util::stream::unfold(
            (handle, view, members, setup, changes, connection),
            |(mut handle, mut view, mut members, mut setup, mut changes, mut connection)| async move {
                loop {
                    let force = tokio::select! {
                        changed = handle.reader.changed() => { if changed.is_err() { return None; } false }
                        changed = handle.devices.changed() => { if changed.is_err() { return None; } true }
                        _ = next_setup_change(&mut changes) => false,
                        // The projection can coalesce a quick disconnect and reconnect
                        // into the same view. Deliveries still need the reconnect edge.
                        _ = next_connection(&mut connection) => {
                            handle.held.reconnected();
                            true
                        },
                    };
                    let current = handle.reader.view();
                    let current_members = handle.members();
                    let current_setup = (handle.accepted)();
                    let relevant = force
                        || current_members != members
                        || current_setup != setup
                        || crate::remote_work::routing_changed(&view, &current);
                    view = current;
                    members = current_members;
                    setup = current_setup;
                    if relevant {
                        return Some(((), (handle, view, members, setup, changes, connection)));
                    }
                }
            },
        )
    }
    pub fn new(
        reader: Reader,
        relay: Option<RelayHandle>,
        devices: Devices,
        accepted: impl Fn() -> SetupState + Send + Sync + 'static,
    ) -> Self {
        Self {
            reader,
            relay,
            devices,
            accepted: Arc::new(accepted),
            setup_changes: None,
            custody: None,
            rental_peer: None,
            rental_ended: None,
            receive_custody: false,
            held: Arc::default(),
            probes: Arc::default(),
            newest: Arc::default(),
        }
    }

    pub fn with_custody(
        mut self,
        custody: Option<Arc<dyn Custody>>,
        receive: bool,
        rented: impl Fn(&str, &ComputerKey) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.custody = custody;
        self.receive_custody = receive;
        self.rental_peer = Some(Arc::new(rented));
        self
    }

    /// Says which rented computers' plans ended: those are never woken, nor said to be waking.
    pub fn with_ended_rentals(mut self, ended: impl Fn(&str, &ComputerKey) -> bool + Send + Sync + 'static) -> Self {
        self.rental_ended = Some(Arc::new(ended));
        self
    }

    fn rental_ended(&self, peer: &ComputerKey) -> bool {
        let Some(scope) = (self.accepted)().id else { return false };
        self.rental_ended.as_ref().is_some_and(|ended| ended(&scope, peer))
    }

    pub async fn hold_if_rental(&self, peer: ComputerKey, request: &Request) -> CustodyStatus {
        if request.validate().is_err() { return CustodyStatus::Refused; }
        self.offer_hold(peer, request, true, None).await
    }

    /// The engine sends followers here only after confirming the earlier holds.
    pub async fn hold_behind(
        &self, peer: ComputerKey, request: &Request, retry_before: Option<tokio::time::Instant>,
    ) -> CustodyStatus {
        if request.validate().is_err() { return CustodyStatus::Refused; }
        self.offer_hold(peer, request, false, retry_before).await
    }

    async fn offer_hold(
        &self, peer: ComputerKey, request: &Request, head: bool, retry_before: Option<tokio::time::Instant>,
    ) -> CustodyStatus {
        if !matches!(
            &request.action,
            Action::Deliver { .. } | Action::Submit { .. }
        ) || (self.accepted)().id.as_deref() != Some(&request.setup)
            || !self.direct_route(&peer)
        {
            return CustodyStatus::Refused;
        }
        if let held::Plan::Wait(status) = self.held.plan(peer, request, false, self.answering(&peer), false) {
            return self.held_deadline(peer, status);
        }
        if !self.active_rental(&peer) { return CustodyStatus::Refused; }
        let Some(custody) = self.custody.as_ref() else { return CustodyStatus::Refused };
        let sleeping = !self.answering(&peer);
        let newest = self.newest_send(&peer);
        if request.needs_direct_delivery() || self.held.batch_ending(peer, request) {
            // HTTP may still work while the delivery socket is down.
            if head && sleeping && self.direct_route(&peer)
                && let Some(wake) = self.attempt(peer, Demand::Queued { newest })
                && !wake.refused()
            {
                let _ = wake.accepted().await;
            }
            return CustodyStatus::Refused;
        }
        // A restart leaves the draft marked tried but loses the in-memory
        // lease. Restore each follower by ID. Only the head can settle it.
        if let Some(deadline) = retry_before {
            match custody.receipt(peer, request).await {
                CustodyReceipt::Held(until) => {
                    let status = CustodyStatus::Held(until);
                    self.held.remember(peer, request, status);
                    return self.held_deadline(peer, status);
                }
                CustodyReceipt::Taken(_) | CustodyReceipt::Unavailable => {
                    self.held.defer(peer, request, Duration::from_secs(60));
                    return CustodyStatus::Unknown;
                }
                CustodyReceipt::Missing | CustodyReceipt::Unsupported => {}
            }
            if deadline <= tokio::time::Instant::now() || !self.direct_route(&peer)
                || !self.active_rental(&peer) || self.held.batch_ending(peer, request)
            {
                return CustodyStatus::Refused;
            }
        }
        let answer = if !head || !sleeping || self.held.recover(peer, request) {
            None
        } else {
            let Some((_, answer)) = self.schedule(peer, Demand::Queued { newest }) else {
                return CustodyStatus::Refused;
            };
            answer
        };
        let (status, result) = custody.hold(peer, request, answer.is_some()).await;
        self.held.remember(peer, request, status);
        if let Some(answer) = answer {
            let accepted = match result {
                // A duplicate may already have been taken. Only a later
                // check of the head can authorize another start.
                HoldWake::Duplicate => false,
                HoldWake::Accepted | HoldWake::Pending => true,
                HoldWake::Refused | HoldWake::Unavailable => false,
            };
            let _ = answer.send(Some(accepted));
        }
        if status != CustodyStatus::Refused && self.answering(&peer) {
            self.tell_held(peer);
        }
        self.held_deadline(peer, status)
    }

    fn direct_route(&self, peer: &ComputerKey) -> bool {
        let view = self.reader.view();
        view.relay_connected && view.roster.member(peer).and_then(Member::host).is_some()
    }

    /// The queue remains the source of demand. Revisit a sleeping owner's
    /// reservation independently of when the encrypted copy expires.
    fn held_deadline(&self, peer: ComputerKey, status: CustodyStatus) -> CustodyStatus {
        if let CustodyStatus::Held(until) = status && self.sleeping_rental(&peer) {
            let next = tokio::time::Instant::now() + Duration::from_secs(60);
            return CustodyStatus::Held(until.min(next));
        }
        status
    }

    /// Tells it, once the relay has it: one connected already asks for it now, any other as it
    /// connects. Again until the relay has passed it on, as this computer's own connection may be
    /// what failed.
    fn tell_held(&self, peer: ComputerKey) {
        let handle = self.clone();
        tokio::spawn(async move {
            let until = Instant::now() + TELL_HELD_FOR;
            while Instant::now() < until {
                let (Some(relay), Some(host)) = (&handle.relay, handle.reader.view().roster.member(&peer).and_then(Member::host)) else { return };
                if !handle.answering(&peer) { return; }
                let mail = json!({"at": handle.reader.now(), "custodyHeld": true});
                let (away, passed_on) = tokio::sync::oneshot::channel();
                // (An answer either way comes with the relay's word that it's done with this.)
                if relay.sender.owner_mail(host, vec![Envelope(mail.as_object().cloned().unwrap_or_default())], away).await.is_ok()
                    && tokio::time::timeout(ASK_HELD, passed_on).await.is_ok()
                    && handle.reader.view().relay_connected
                {
                    return;
                }
                tokio::time::sleep(ASK_HELD).await;
            }
        });
    }

    /// Whether every other computer tells this one of what it leaves with the relay for it.
    /// COMPAT(2027-06-25): One of 0.8.0-beta.103 or earlier doesn't. Goes when all supported peers and rollback releases name it.
    fn all_tell_held(&self) -> bool {
        let view = self.reader.view();
        view.roster.members.iter().all(|member| view.advertises(&member.key, TELLS_HELD))
    }

    pub fn is_rental(&self, peer: &ComputerKey) -> bool {
        let view = self.reader.view();
        let Some(scope) = (self.accepted)().id else {
            return false;
        };
        view.roster.member(peer).is_some()
            && (view.advertises(peer, "rental.guest")
                || self
                    .rental_peer
                    .as_ref()
                    .is_some_and(|rented| rented(&scope, peer)))
    }

    /// Elect one caller before either a custody upload or a direct wake
    /// can reach the broker. Followers may upload, but with wake disabled.
    fn schedule(&self, peer: ComputerKey, demand: Demand) -> Option<(Wake, Option<tokio::sync::watch::Sender<Option<bool>>>)> {
        let view = self.reader.view();
        if !view.relay_connected { return None; }
        let mut wakes = self.reader.wakes.lock().unwrap();
        wakes.retain(|key, _| view.roster.member(key).is_some());
        let last_heard = view.confirmed_announcement(&encode(&peer)).and_then(|said| said.received_at);
        if let Some(previous) = wakes.get_mut(&peer).filter(|wake| !wake.answered(last_heard))
            && (!previous.refused() || matches!(demand, Demand::Join))
        {
            if let Demand::Queued { newest } = demand && newest > previous.joined {
                match self.reader.join_wake_locked(peer, newest) {
                    Ok(()) => previous.joined = newest,
                    Err(error) => eprintln!("Keeping the messages waiting for a sandbox: {error}"),
                }
            }
            return Some((previous.clone(), None));
        }
        let newest = match demand {
            Demand::Queued { newest } => Some(newest),
            Demand::Direct | Demand::Join => None,
        };
        if !self.reader.reserve_wake_locked(peer, newest) && newest.is_some() { return None; }
        let (answer, accepted) = tokio::sync::watch::channel(None);
        let wake = Wake {
            began: tokio::time::Instant::now(), at: self.reader.now(),
            last_heard, joined: newest.unwrap_or_default(), accepted,
        };
        wakes.insert(peer, wake.clone());
        Some((wake, Some(answer)))
    }

    fn attempt(&self, peer: ComputerKey, demand: Demand) -> Option<Wake> {
        let custody = self.custody.clone()?;
        let (wake, answer) = self.schedule(peer, demand)?;
        if let Some(answer) = answer {
            tokio::spawn(async move {
                let _ = answer.send(Some(custody.wake(peer).await));
            });
        }
        Some(wake)
    }

    /// The letter driver must stay free to receive mail while a guest
    /// starts. Normal announcements resume delivery with the original id.
    pub(crate) fn start_for_letter(&self, peer: ComputerKey, newest: u64) {
        if self.direct_route(&peer) && self.sleeping_rental(&peer) {
            let _ = self.attempt(peer, Demand::Queued { newest });
        }
    }

    /// The original Connect route answers as soon as the broker accepts.
    pub(crate) async fn wake_rental(&self, peer: ComputerKey, retry: bool) -> bool {
        if !self.sleeping_rental(&peer) { return false; }
        let Some(wake) = self.attempt(peer, if retry { Demand::Direct } else { Demand::Join }) else { return false };
        !wake.refused() && wake.accepted().await
    }

    pub fn sleeping_rental(&self, peer: &ComputerKey) -> bool {
        !self.answering(peer) && self.active_rental(peer)
    }

    pub(crate) fn active_rental(&self, peer: &ComputerKey) -> bool {
        self.is_rental(peer) && !self.rental_ended(peer)
            && self.reader.view().rental_plans.as_ref().is_none_or(|plans|
                plans.get(peer).is_some_and(|plan| plan.live()))
    }

    fn answering(&self, peer: &ComputerKey) -> bool {
        let view = self.reader.view();
        let id = encode(peer);
        let heard = view.announcement(&id).and_then(|said| said.heard);
        view.relay_connected && heard.is_some() && !view.reach.peer_is_away(&id, heard, self.reader.now())
    }

    fn recent_wake(&self, peer: &ComputerKey) -> Option<Wake> {
        self.reader.wakes.lock().unwrap().get(peer).filter(|wake| !wake.refused()).cloned()
    }

    fn awaiting_guest(&self, peer: &ComputerKey) -> bool {
        let view = self.reader.view();
        view.wakes_by_itself(peer) && view.confirmed_announcement(&encode(peer)).is_none()
    }

    pub fn awaiting_work(&self, peer: &ComputerKey) -> bool {
        self.sleeping_rental(peer) || self.recent_wake(peer).is_some() || self.awaiting_guest(peer)
    }

    /// Admission for an immediate action, before allocating a call or sending its first byte.
    /// Reads and durable changes wait for ordinary presence. They never enter this path.
    pub async fn before_work(&self, peer: ComputerKey, needs: &[&str]) -> Result<(), WakeFailed> {
        // A first heartbeat can restore reach before the guest and this box have
        // advertised all their services to each other. Join the same wait then too.
        let join = if self.sleeping_rental(&peer) {
            None
        } else if let Some(wake) = self.recent_wake(&peer) {
            Some(wake)
        } else {
            // Another computer or the scheduler may have started it. The
            // guest is already answering, so wait without another wake.
            let mut reader = self.reader.watch();
            let view = reader.view();
            if !self.awaiting_guest(&peer) { return Ok(()); }
            let failed = || WakeFailed(view.roster.member(&peer).map_or_else(|| "the sandbox".into(), |m| m.name.clone()));
            return tokio::time::timeout(WakeStatus::WORK_WAITS, async {
                while self.awaiting_guest(&peer) {
                    if !self.active_rental(&peer) || !self.answering(&peer) { return Err(failed()); }
                    reader.changed().await.map_err(|_| failed())?;
                }
                if !self.answering(&peer) || !self.active_rental(&peer) { return Err(failed()); }
                Ok(())
            }).await.unwrap_or_else(|_| Err(failed()));
        };
        self.wait_for_work(peer, needs, true, join).await
    }

    /// The same admission after a live guest explicitly fenced a call. Its journal owns
    /// any retry of that call, with the original ID.
    pub(crate) async fn after_fence(&self, peer: ComputerKey, needs: &[&str]) -> Result<(), WakeFailed> {
        self.wait_for_work(peer, needs, false, None).await
    }

    async fn wait_for_work(&self, peer: ComputerKey, needs: &[&str], retry: bool, join: Option<Wake>) -> Result<(), WakeFailed> {
        let mut reader = self.reader.watch();
        let view = reader.view();
        let failed = || WakeFailed(view.roster.member(&peer).map_or_else(|| "the sandbox".into(), |m| m.name.clone()));
        if !self.active_rental(&peer) { return Err(failed()); }
        let wake = join.or_else(|| self.attempt(peer, if retry { Demand::Direct } else { Demand::Join })).ok_or_else(failed)?;
        let until = wake.began + WakeStatus::WORK_WAITS;
        let since = wake.at;
        let setup = self.setup_id();
        let id = encode(&peer);
        let ready = async {
            if !wake.accepted().await { return Err(failed()); }
            loop {
                let current = reader.view();
                if current.roster.member(&peer).is_none() || current.rental_ended(&peer) || self.setup_id() != setup {
                    return Err(failed());
                }
                // Reuse the start of the shared attempt, not the time this waiter joined.
                let told = current.confirmed_announcement(&id).and_then(|said| said.received_at);
                if self.answering(&peer) && !current.away(&peer) && current.work_admitted(&id)
                    && reader.work_announced_to(&peer) && told.is_some_and(|at| at >= since)
                    && needs.iter().all(|feature| current.advertises(&peer, feature))
                {
                    return Ok(());
                }
                reader.changed_or_agents_told().await.map_err(|_| failed())?;
            }
        };
        tokio::time::timeout_at(until, ready).await.unwrap_or_else(|_| Err(failed()))
    }

    pub fn wake_status(&self, peer: ComputerKey) -> Option<WakeStatus> {
        if self.rental_ended(&peer) { None } else { self.reader.wake_status(peer) }
    }

    /// Subscribe to grant and accepted-setup changes independently of relay announcements.
    pub fn with_setup_changes(
        mut self,
        subscribe: impl Fn() -> SetupChanges + Send + Sync + 'static,
    ) -> Self {
        self.setup_changes = Some(Arc::new(subscribe));
        self
    }

    pub(crate) fn setup_id(&self) -> Option<String> {
        (self.accepted)().id
    }

    /// Read the durable move journal again before deciding where an effect can
    /// run. The accepted replacement is independent of the current live owner.
    pub fn scope(
        &self,
        session: &str,
        original_issuer: Option<ComputerKey>,
    ) -> Result<Scope, Error> {
        if !session_id(session) {
            return Err(Error::Invalid);
        }
        let setup = (self.accepted)();
        let view = self.reader.view();
        let mut inventory = view.local.ownership.clone();
        inventory.frozen.clear();
        inventory.journal.clear();
        inventory.replacements = resolved_replacements(&view, &setup);
        crate::moves::locate_checked(&self.reader.run, &mut inventory)?;
        if view.local.holds(session) {
            inventory
                .held
                .insert((RecordScope::Session, session.into()));
        }
        let now = self.reader.now();
        let owner = inventory.owner_of(
            RecordScope::Session,
            session,
            &view.roster,
            &view.announced,
            &view.reach,
            now,
        );
        let owner = owner.map(|owner| {
            let features = if owner.local {
                view.features().into_iter().map(str::to_owned).collect()
            } else {
                owner
                    .key
                    .and_then(|key| view.announced.get(&encode(&key)))
                    .and_then(|said| said.features.clone())
                    .unwrap_or_default()
            };
            PeerOwner {
                key: owner.key,
                name: owner.name,
                features,
                local: owner.local,
                reachable: owner.local || (view.relay_connected && owner.reachable),
            }
        });
        let held = inventory.frozen.contains(session);
        let retiring = inventory
            .journal
            .get(&(RecordScope::Session, session.into()))
            .is_some_and(|move_to| move_to.retiring);
        Ok(Scope {
            setup: setup.id,
            here: view.roster.here,
            owner,
            // A newer move announcement can locate a delivery without
            // granting authority to perform a forwarded mutation.
            letter_home: view
                .move_address(session, now, &inventory)
                .and_then(|(key, at)| Some((decode_exact(&key)?, at))),
            letter_held: held && !retiring,
            receipt_issuer: original_issuer
                .map(|key| *inventory.replacements.get(&key).unwrap_or(&key)),
            held,
        })
    }

    pub fn current_pairing(&self, key: &ComputerKey, pairing: &str) -> PairingState {
        let accepted = (self.accepted)();
        if accepted.grants_disabled {
            return PairingState::Revoked;
        }
        self.devices
            .forwarded_pairing(key, pairing, accepted.grants_current)
    }

    pub fn receipt_issuers(&self) -> BTreeMap<ComputerKey, ComputerKey> {
        resolved_replacements(&self.reader.view(), &(self.accepted)())
    }

    /// This computer as its setup knows it: on a Mac its key and name come from Kuvo Helper,
    /// never from a file.
    pub fn here(&self) -> PeerOwner {
        let view = self.reader.view();
        PeerOwner {
            key: view.roster.here,
            name: view.roster.name.clone(),
            local: true,
            reachable: true,
            features: view.features().into_iter().map(str::to_owned).collect(),
        }
    }

    /// Known remote members in setup order, including computers that are offline.
    pub fn members(&self) -> Vec<PeerOwner> {
        if (self.accepted)().id.is_none() {
            return Vec::new();
        }
        let view = self.reader.view();
        let now = self.reader.now();
        view.roster
            .members
            .iter()
            .map(|peer| {
                let key = encode(&peer.key);
                let announcement = view.announced.get(&key);
                let heard = announcement.map(|said| said.heard.unwrap_or(said.at));
                PeerOwner {
                    key: Some(peer.key),
                    name: peer.name.clone(),
                    local: false,
                    reachable: view.relay_connected
                        && peer.address.is_some()
                        && !view.reach.peer_is_away(&key, heard, now),
                    features: announcement
                        .and_then(|said| said.features.clone())
                        .unwrap_or_default(),
                }
            })
            .collect()
    }

    /// Keep receipt lookup available when the session moved. Only an approved
    /// replacement may stand in for the immutable issuer of that receipt.
    /// The effect itself still requires current ownership and a current grant.
    pub fn admit(&self, incoming: &Incoming) -> Result<Admission, Error> {
        let view = self.reader.view();
        if view.roster.member(&incoming.peer).is_none() {
            return Err(Error::UnknownPeer);
        }
        let issuer = match &incoming.request.action {
            Action::Outcome { issuer, .. } => Some(*issuer),
            _ => None,
        };
        let scope = self.scope(&incoming.request.session, issuer)?;
        if scope.setup.as_deref() != Some(incoming.request.setup.as_str()) {
            return Err(Error::SetupChanged);
        }
        let local = if issuer.is_some() {
            scope.here.is_some() && scope.receipt_issuer == scope.here
        } else {
            scope.owner.as_ref().is_some_and(|owner| owner.local) && !scope.held
        };
        if !local {
            // (Just started, its list of its own conversations still the one it kept: one that
            // came since isn't in it, and no other computer is said to have it. Not moved: asked
            // again once that list is read.)
            if issuer.is_none()
                && scope.owner.is_none()
                && !scope.held
                && !view.local.knows_its_own()
            {
                return Ok(Admission::Listing);
            }
            return Ok(Admission::OwnerChanged);
        }
        if matches!(
            incoming.from,
            From::Earlier {
                replay_only: true,
                ..
            }
        ) {
            return Ok(Admission::Revoked);
        }
        Ok(match &incoming.request.submitter {
            Submitter::Computer => Admission::Allowed,
            Submitter::Paired { key, pairing } => match self.current_pairing(key, pairing) {
                PairingState::Allowed => Admission::Allowed,
                PairingState::Revoked => Admission::Revoked,
                PairingState::Checking => Admission::Checking,
            },
            Submitter::Ssh { key }
                if view.roster.here == Some(*key) || view.roster.member(key).is_some() =>
            {
                Admission::Allowed
            }
            Submitter::Ssh { .. } => Admission::Revoked,
        })
    }

    /// `request` asked of `peer`, waiting at most `wait` for its answer. A failure says whether
    /// any of it left here (see [`Failed`]).
    pub async fn request(
        &self,
        peer: ComputerKey,
        request: Request,
        wait: Duration,
    ) -> Result<Reply, Failed> {
        request.validate().map_err(Failed::Unsent)?;
        self.request_validated(peer, request, wait).await
    }

    async fn request_validated(
        &self,
        peer: ComputerKey,
        request: Request,
        wait: Duration,
    ) -> Result<Reply, Failed> {
        // If a rental is asleep, hand off the already-durable operation before waiting on
        // a websocket. Even after custody, keep the local operation as tried until owner ack.
        let delivery = matches!(&request.action, Action::Deliver { .. } | Action::Submit { .. });
        // A plan ending (or a plan refresh) cannot undo a previous hold.
        // Only the decision to start a new one depends on the plan.
        let sandbox = delivery && self.is_rental(&peer);
        let rental = sandbox && self.custody.is_some() && !self.rental_ended(&peer);
        let reachable = delivery && self.answering(&peer);
        let checking = if delivery && self.custody.is_some() {
            // The owner announces this only after subscribing to requests.
            // The first packet from a starting computer can precede that by seconds.
            let view = self.reader.view();
            let ready = view.confirmed_announcement(&encode(&peer))
                .is_some_and(|said| said.supports("typed.submission-recovery"));
            match self.held.plan(peer, &request, true, reachable, ready) {
                // An unheld draft needs the same live receiver as a receipt
                // check. Leave it unsent until the guest advertises that worker.
                held::Plan::Send if rental && reachable && !ready => {
                    return Err(Failed::Unsent(Error::Unreachable));
                }
                held::Plan::Send => None,
                held::Plan::Wait(status) => {
                    self.address(peer, &request.setup).map_err(Failed::Unsent)?;
                    return Err(match self.held_deadline(peer, status) {
                        CustodyStatus::Held(until) => Failed::Custody(until),
                        _ => Failed::Unanswered(Error::Unreachable),
                    });
                }
                held::Plan::Check(status) => Some(status),
            }
        } else { None };
        if delivery && !sandbox && checking.is_none() {
            self.before_delivery(peer, &request.setup).await.map_err(Failed::Unsent)?;
        }
        let away = rental && checking.is_none() && !reachable;
        if away {
            match self.offer_hold(peer, &request, true, None).await {
                CustodyStatus::Held(until) => return Err(Failed::Custody(until)),
                CustodyStatus::Unknown => return Err(Failed::Unanswered(Error::Unreachable)),
                CustodyStatus::Refused => return Err(Failed::Unsent(Error::Unreachable)),
            }
        }
        if self.sleeping_rental(&peer) {
            // Receipt and outcome queries wait for presence too.
            return Err(Failed::Unsent(Error::Unreachable));
        }
        let held_request = (rental && checking.is_none()).then(|| request.clone());
        let (relay, mut events, host, mails, awaited) = match self.outgoing(peer, request, checking.is_some()) {
            Ok(outgoing) => outgoing,
            Err(error) => {
                if !away && let Some(request) = &held_request {
                    match self.offer_hold(peer, request, true, None).await {
                        CustodyStatus::Held(until) => return Err(Failed::Custody(until)),
                        CustodyStatus::Unknown => return Err(Failed::Unanswered(error)),
                        CustodyStatus::Refused => {}
                    }
                }
                return Err(Failed::Unsent(error));
            }
        };
        let to = host.address;
        // An earlier box assembles multipart requests by stable payload ID,
        // so parts accepted on two tries could form one complete request.
        // Modern requests include a new nonce on each try.
        let legacy_multipart = mails.len() > 1 && matches!(&awaited, Awaited::Receipt { .. });
        let answered = async {
            let (could_not_deliver, mut failed) = tokio::sync::oneshot::channel();
            match relay
                .sender
                .owner_mail(host, mails, could_not_deliver)
                .await
            {
                Err(crate::relay::Error::Offline) => return Err(Failed::Unsent(Error::Offline)),
                sent => sent.map_err(|error| Failed::Unanswered(error.into()))?,
            }
            let mut watching_delivery = true;
            loop {
                let event = tokio::select! {
                    result = &mut failed, if watching_delivery => {
                        if result.is_ok() {
                            return Err(if legacy_multipart {
                                Failed::Unanswered(Error::Unreachable)
                            } else {
                                Failed::Unsent(Error::Unreachable)
                            });
                        }
                        watching_delivery = false;
                        continue;
                    }
                    event = next(&mut events) => event.map_err(Failed::Unanswered)?,
                };
                undelivered(&event, to)?;
                let RelayEvent::Mail { key, envelope, .. } = event.as_ref() else {
                    continue;
                };
                if *key == peer
                    && let Some(reply) = self
                        .answer(&awaited, peer, envelope)
                        .map_err(Failed::Unanswered)?
                {
                    return Ok(reply);
                }
            }
        };
        let result = tokio::time::timeout(wait, answered)
            .await
            .unwrap_or(Err(Failed::Unanswered(Error::Timeout)));
        if let Some(CustodyStatus::Held(until)) = checking && result.is_err()
            && until > tokio::time::Instant::now()
        {
            return Err(Failed::Custody(until));
        }
        if (result.is_err() || result.as_ref().is_ok_and(|reply| reply.status == 503))
            && !away
            && let Some(request) = &held_request
        {
            match self.offer_hold(peer, request, true, None).await {
                CustodyStatus::Held(until) => return Err(Failed::Custody(until)),
                CustodyStatus::Unknown => return Err(Failed::Unanswered(Error::Unreachable)),
                CustodyStatus::Refused => {}
            }
        }
        result
    }

    /// What goes to `peer` for `request`, and the answer it waits for: anything that stops it
    /// here, before any of it leaves.
    fn outgoing(
        &self,
        peer: ComputerKey,
        request: Request,
        checking: bool,
    ) -> Result<
        (
            &RelayHandle,
            broadcast::Receiver<Arc<RelayEvent>>,
            kuvo_wire::keys::Host,
            Vec<Envelope>,
            Awaited,
        ),
        Error,
    > {
        let relay = self.relay.as_ref().ok_or(Error::Offline)?;
        let events = relay.subscribe().ok_or(Error::Offline)?;
        let (here, host) = self.address(peer, &request.setup)?;
        let features = self
            .reader
            .view()
            .announced
            .get(&encode(&peer))
            .and_then(|said| said.features.clone())
            .unwrap_or_default();
        let mail = |field: &str, packet: Value| {
            work_queue_mails(json!({ (field): packet }), self.reader.now()).ok_or(Error::TooLarge)
        };
        let (mails, awaited) = match kuvo_engine::OwnerMail::of(&features) {
            kuvo_engine::OwnerMail::Neither => return Err(Error::NeedsUpdate),
            kuvo_engine::OwnerMail::Scoped => {
                let (kind, given) = earlier::mail(&request, &peer)?;
                (
                    mail(kind.field(), given)?,
                    Awaited::Receipt { kind, request },
                )
            }
            kuvo_engine::OwnerMail::Requests => {
                let mut random = [0; 16];
                getrandom::fill(&mut random).map_err(io::Error::other)?;
                let packet = RequestPacket {
                    nonce: encode(&random),
                    to: peer,
                    request,
                };
                // COMPAT(2027-06-25): an older owner can replay its decision only
                // on the original request. Goes when every supported owner names CHECK_HELD.
                let mails = if checking && features.iter().any(|name| name == CHECK_HELD) {
                    mail("custodyCheck", json!(held::Question::new(&packet)))?
                } else {
                    mail("ownerRequest", serde_json::to_value(&packet).map_err(|_| Error::Invalid)?)?
                };
                (mails, Awaited::Reply { packet, here })
            }
        };
        Ok((relay, events, host, mails, awaited))
    }

    /// `envelope` from `peer`, if it's the answer `awaited`.
    fn answer(
        &self,
        awaited: &Awaited,
        peer: ComputerKey,
        envelope: &Envelope,
    ) -> Result<Option<Reply>, Error> {
        match awaited {
            Awaited::Receipt { kind, request } => {
                Ok(decode::<earlier::Receipt>(envelope, kind.receipt())
                    .and_then(|receipt| receipt.reply(request, &peer)))
            }
            Awaited::Reply { packet, here } => {
                let Some(answer) = decode::<ReplyPacket>(envelope, "ownerReply") else {
                    return Ok(None);
                };
                if answer.nonce != packet.nonce
                    || answer.to != *here
                    || answer.setup != packet.request.setup
                    || answer.operation != packet.request.operation
                    || !status(answer.reply.status)
                {
                    return Ok(None);
                }
                self.address(peer, &packet.request.setup)?;
                Ok(Some(answer.reply))
            }
        }
    }

    pub fn incoming(&self) -> Result<IncomingRequests, Error> {
        let events = self
            .relay
            .as_ref()
            .and_then(RelayHandle::subscribe)
            .ok_or(Error::Offline)?;
        Ok(IncomingRequests {
            handle: self.clone(),
            events,
            ask_held: tokio::time::Instant::now(),
            last_take: None,
        })
    }

    pub async fn reply(&self, incoming: &Incoming, reply: Reply) -> Result<(), Error> {
        if !status(reply.status) {
            return Err(Error::Invalid);
        }
        if incoming.is_custody() {
            // Ownership can be frozen or not yet discovered after restart (409). Never turn
            // an uncertain refusal into deletion of the only surviving copy of the send.
            // 403 here is an explicit revoked submitter; all other refusals can expire.
            let settled = (200..300).contains(&reply.status) || reply.status == 403;
            if settled && let Some(custody) = &self.custody {
                let reply = held::compact(reply);
                custody.acknowledge(incoming.peer, &incoming.request, &reply).await;
                self.held.released.notify_one();
                self.decided(incoming, reply).await;
            }
            return Ok(());
        }
        let relay = self.relay.as_ref().ok_or(Error::Offline)?;
        let (here, host) = self.address(incoming.peer, &incoming.request.setup)?;
        let nonce = match &incoming.from {
            From::Custody => unreachable!("handled above"),
            From::Request { nonce } => nonce.clone(),
            From::Earlier { kind, .. } => {
                // (None while this computer can't say: the earlier Kuvo sends it again.)
                let now = self.reader.now();
                let Some(receipt) = earlier::receipt(*kind, &incoming.request, &here, &reply, now)
                else {
                    return Ok(());
                };
                for mail in work_queue_mails(receipt, now).ok_or(Error::TooLarge)? {
                    relay.sender.mail(host.clone(), mail).await?;
                }
                return Ok(());
            }
        };
        let view = self.reader.view();
        let answered = crate::Answered {
            status: reply.status,
            value: reply.body,
            changes: !matches!(incoming.request.action, Action::Outcome { .. }),
            here: &view.roster.name,
        };
        let mails = crate::answer_mails(answered, self.reader.now(), |status, body| {
            json!({"ownerReply": ReplyPacket {
                nonce: nonce.clone(),
                to: incoming.peer,
                setup: incoming.request.setup.clone(),
                operation: incoming.request.operation.clone(),
                reply: Reply { status, body },
            }})
        });
        for mail in mails {
            relay.sender.mail(host.clone(), mail).await?;
        }
        Ok(())
    }

    fn address(
        &self,
        peer: ComputerKey,
        setup: &str,
    ) -> Result<(ComputerKey, kuvo_wire::keys::Host), Error> {
        if (self.accepted)().id.as_deref() != Some(setup) {
            return Err(Error::SetupChanged);
        }
        let view = self.reader.view();
        let here = view.roster.here.ok_or(Error::SetupChanged)?;
        let host = view
            .roster
            .member(&peer)
            .and_then(|member| member.host())
            .ok_or(Error::UnknownPeer)?;
        Ok((here, host))
    }

    /// The accepted member destination of an ordinary Work Queue action.
    pub fn work_queue_destination(
        &self,
        peer: ComputerKey,
    ) -> Result<(Arc<View>, String, kuvo_wire::keys::Host), Error> {
        let setup = (self.accepted)().id.ok_or(Error::SetupChanged)?;
        let (_, host) = self.address(peer, &setup)?;
        Ok((self.reader.view(), setup, host))
    }

    /// COMPAT(2027-03-11): A released Mac outside any setup, as this computer lists it.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub fn released_destination(
        &self,
        peer: ComputerKey,
    ) -> Result<(Arc<View>, kuvo_wire::keys::Host), Error> {
        if (self.accepted)().id.is_some() {
            return Err(Error::SetupChanged);
        }
        let view = self.reader.view();
        let host = view
            .roster
            .member(&peer)
            .and_then(|member| member.host())
            .ok_or(Error::UnknownPeer)?;
        Ok((view, host))
    }
}

impl IncomingRequests {
    pub async fn recv(&mut self) -> Result<Incoming, Error> {
        loop {
            let event = tokio::select! {
                event = self.events.recv() => match event {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // (It may have been told among those.)
                        self.ask_held = self.ask_held.min(tokio::time::Instant::now() + ASK_HELD);
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => return Err(Error::Offline),
                },
                () = self.handle.held.released.notified(), if self.handle.receive_custody => {
                    self.ask_held = tokio::time::Instant::now();
                    continue;
                }
                () = tokio::time::sleep_until(self.ask_held), if self.handle.receive_custody && self.handle.custody.is_some() => {
                    self.last_take = Some(tokio::time::Instant::now());
                    let taken = self.handle.custody.as_ref().expect("checked").take().await;
                    // (One stays held until it's taken in here: asked again for it, and for the next.)
                    let more = !matches!(taken, Ok(None));
                    self.ask_held = tokio::time::Instant::now() + if more || !self.handle.all_tell_held() { ASK_HELD } else { ASK_HELD_ANYWAY };
                    if let Ok(Some((peer, request))) = taken
                        && request.validate().is_ok() && matches!(&request.action, Action::Deliver { .. } | Action::Submit { .. })
                        && (self.handle.accepted)().id.as_deref() == Some(&request.setup)
                        && self.handle.reader.view().roster.member(&peer).is_some() {
                        return Ok(Incoming { peer, request, from: From::Custody });
                    }
                    continue;
                }
            };
            let told = match event.as_ref() {
                RelayEvent::Connected(_) => true,
                RelayEvent::Mail { envelope, received, .. } => envelope.0.contains_key("custodyHeld")
                    && self.last_take.is_none_or(|started| *received > started),
                _ => false,
            };
            if told {
                self.ask_held = tokio::time::Instant::now();
            }
            let RelayEvent::Mail { key, envelope, .. } = event.as_ref() else {
                continue;
            };
            if let Some(question) = decode::<held::Question>(envelope, "custodyCheck") {
                self.handle.check_held(*key, question).await;
                continue;
            }
            let here = self.handle.reader.view().roster.here;
            if let Some((kind, request, replay_only)) =
                here.and_then(|here| earlier::given(envelope, &here))
            {
                if request.validate().is_ok() && self.handle.address(*key, &request.setup).is_ok() {
                    return Ok(Incoming {
                        peer: *key,
                        request,
                        from: From::Earlier { kind, replay_only },
                    });
                }
                continue;
            }
            let Some(packet) = decode::<RequestPacket>(envelope, "ownerRequest") else {
                continue;
            };
            if packet.request.validate().is_err() || decode_exact::<16>(&packet.nonce).is_none() {
                continue;
            }
            if self
                .handle
                .address(*key, &packet.request.setup)
                .is_ok_and(|(here, _)| here == packet.to)
            {
                return Ok(Incoming {
                    peer: *key,
                    request: packet.request,
                    from: From::Request {
                        nonce: packet.nonce,
                    },
                });
            }
        }
    }
}

fn resolved_replacements(view: &View, setup: &SetupState) -> BTreeMap<ComputerKey, ComputerKey> {
    let accepted = |key: &ComputerKey| {
        view.roster.here.as_ref() == Some(key) || view.roster.member(key).is_some()
    };
    setup
        .replacements
        .keys()
        .filter_map(|key| {
            if accepted(key) {
                return None;
            }
            let mut seen = HashSet::new();
            let mut issuer = key;
            while seen.insert(issuer) {
                issuer = setup.replacements.get(issuer)?;
                if accepted(issuer) {
                    return Some((*key, *issuer));
                }
            }
            None
        })
        .collect()
}

impl Request {
    fn needs_direct_delivery(&self) -> bool {
        if let Action::Deliver { message } = &self.action
            && message.pointer("/draft/message/files").and_then(Value::as_array)
                .is_some_and(|files| files.iter().any(|file| file["kept"].is_object()))
        {
            return true;
        }
        // Leave room for the envelope and its seal under custody's 24 KiB
        // limit. Going directly is also safe for a draft just below it.
        ordinary(&json!({"custodyRequest":self})).len() > 23 * 1024
    }

    pub fn validate(&self) -> Result<(), Error> {
        let valid = self
            .setup
            .strip_prefix("set_")
            .is_some_and(|token| decode_exact::<16>(token).is_some())
            && session_id(&self.session)
            && decode_exact::<32>(&self.operation).is_some()
            && match &self.submitter {
                Submitter::Paired { pairing, .. } => pairing.is_empty() || token(pairing, 32),
                _ => true,
            };
        if !valid {
            return Err(Error::Invalid);
        }
        let (body, max) = match &self.action {
            Action::Submit { draft } => (draft, MAX_SCOPED_BODY),
            Action::Deliver { message } => {
                if let Some(draft) = message.get("draft") {
                    (draft, MAX_ADDRESSED_BODY)
                } else if let Some(prompt) = message.get("prompt") {
                    (prompt, MAX_SCOPED_BODY)
                } else {
                    (message, MAX_ADDRESSED_BODY)
                }
            }
            Action::Outcome { .. } => return Ok(()),
        };
        if ordinary(body).len() > max {
            return Err(Error::TooLarge);
        }
        Ok(())
    }
}

pub(crate) fn session_id(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|id| token(id, 95))
}

fn token(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

fn status(status: u16) -> bool {
    (200..=599).contains(&status)
}

/// A lost relay connection or a destination leaving after the request may
/// have reached it cannot say whether it took it. A correlated unreachable
/// comes from this request's own fence, never an unrelated peer packet.
fn undelivered(event: &RelayEvent, to: kuvo_wire::keys::Address) -> Result<(), Failed> {
    match event {
        RelayEvent::Disconnected(_) => Err(Failed::Unanswered(Error::Offline)),
        RelayEvent::Gone { address, .. } if *address == to => Err(Failed::Unanswered(Error::Gone)),
        _ => Ok(()),
    }
}

async fn next_connection(events: &mut Option<broadcast::Receiver<Arc<RelayEvent>>>) {
    while let Some(receive) = events {
        match receive.recv().await {
            Ok(event) if matches!(event.as_ref(), RelayEvent::Connected(_)) => return,
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => return,
            Err(broadcast::error::RecvError::Closed) => *events = None,
        }
    }
    std::future::pending::<()>().await;
}

async fn next(events: &mut broadcast::Receiver<Arc<RelayEvent>>) -> Result<Arc<RelayEvent>, Error> {
    loop {
        match events.recv().await {
            Ok(event) => return Ok(event),
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return Err(Error::Offline),
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(envelope: &Envelope, field: &str) -> Option<T> {
    if let Some(work_queue) = envelope.0.get("workQueue") {
        if work_queue.get("memory").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        return serde_json::from_value(work_queue.get(field)?.clone()).ok();
    }
    // The first Rust ownership interface used one top-level mail field.
    serde_json::from_value(envelope.0.get(field)?.clone()).ok()
}

mod key_text {
    use super::*;
    use serde::{Deserializer, Serializer};
    pub(super) fn serialize<S: Serializer>(
        key: &ComputerKey,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&encode(key))
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<ComputerKey, D::Error> {
        let text = String::deserialize(deserializer)?;
        decode_exact(&text).ok_or_else(|| serde::de::Error::custom("invalid computer key"))
    }
}
