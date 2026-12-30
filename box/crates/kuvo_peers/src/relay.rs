//! The Tokio owner of one reconnecting relay socket. An accepted send has been written to the
//! socket. Peer mail still needs an authenticated application receipt before it can be retired.

use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::messages::Messages;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use kuvo_wire::{
    frames::{self, FromRelay, Kind, relay_hello, relay_send},
    keys::{Address, Host, Identity, address_of},
    mail::Envelope,
};
use tokio::{
    net::TcpStream,
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{self, Instant},
};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{Message as Ws, protocol::WebSocketConfig},
};

use crate::{
    memory_read::{Fences, is_memory},
    parts::WorkQueueParts,
    session::{self, BoxHello, ClientHello, Id, Output, Sessions},
};

mod door;
pub(crate) mod still;
pub mod renewal;
mod traffic;

const WELCOME_WITHIN: Duration = Duration::from_secs(15);
const DELIVERY_RECONNECT_WITHIN: Duration = Duration::from_secs(2);
// The relay checks for any pong or binary activity every 30 seconds. A self-echo
// must leave margin for delayed pongs (including when incoming events are backed up).
/// The relay pings every 30 seconds. With nothing heard for this long, a computer asks the relay for
/// a sign of life itself: well before a proxy between them ends a connection as idle (100 seconds).
/// Longer than the main computer's 40 seconds from one lease renewal to the next, which spares it
/// the pings between.
const CHECK_AFTER: Duration = Duration::from_secs(45);
const ALIVE_FOR: Duration = Duration::from_secs(90);
/// The system's own probes, which end at the first machine on the way and cost the relay nothing.
/// They find a connection the network has forgotten within seconds, and one that's cut in under
/// ninety.
const PROBE_EVERY: Duration = Duration::from_secs(10);
const PROBES: u32 = 7;
/// How long the resident's connection stays once nobody is left to write to it: the end of a removal
/// or of adding a computer still goes, and comes again if it was lost.
const LINGER: Duration = Duration::from_secs(120);
fn linger() -> Duration {
    cfg!(debug_assertions)
        .then(|| std::env::var("KUVO_TEST_RELAY_LINGER_MS").ok()?.parse().ok())
        .flatten()
        .map_or(LINGER, Duration::from_millis)
}

/// The reason a connection ends that nobody needs.
pub const ALONE: &str = "no other computer to reach";
const INSTALLER: &[u8] = b"kuvo installer v1\0";
const INSTALLER_LIMIT: usize = 50_000;
const WRITE_WITHIN: Duration = Duration::from_secs(15);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type Reply<T> = oneshot::Sender<Result<T, Error>>;

pub struct Config {
    pub url: String,
    pub secret: [u8; 32],
    pub key: [u8; 32],
    pub hello: BoxHello,
    /// Device public keys and the identifiers of their pairing grants.
    pub grants: HashMap<[u8; 32], String>,
    /// Ordinary mail must come from a roster address and authenticate with its key.
    pub peers: Vec<Host>,
    /// Direct historical SSH enrollers can send mail even before supplying an address.
    pub legacy_enrollers: Vec<[u8; 32]>,
}

#[derive(Debug)]
pub enum Event {
    Connected(Address),
    Disconnected(Error),
    Unreachable(Address),
    Gone {
        address: Address,
        replaced: bool,
    },
    Session(session::Event),
    Mail {
        from: Address,
        key: [u8; 32],
        envelope: Envelope,
    },
    Removal {
        from: Address,
        hinted_key: [u8; 32],
        envelope: Envelope,
    },
}

/// An observation of the resident's one relay connection. Lossless session ownership remains
/// with the resident. Subscribers can recover after lag from the next full peer exchange.
#[derive(Debug)]
pub enum RelayEvent {
    Connected(Address),
    Disconnected(String),
    Unreachable { address: Address, received: Instant },
    /// Something came from a computer that isn't trusted any more and that `RelayHandle::stay`
    /// named, at most every 30 seconds. What it said isn't read.
    Back(Address),
    Gone {
        address: Address,
        replaced: bool,
        received: Instant,
    },
    Session(session::Event),
    Mail {
        from: Address,
        key: [u8; 32],
        envelope: Envelope,
        received: Instant,
    },
    /// Authenticated static key, prior to roster admission. Only setup consumes this exchange.
    Installer {
        from: Address,
        key: [u8; 32],
        payload: Vec<u8>,
    },
    Removal {
        from: Address,
        hinted_key: [u8; 32],
        envelope: Envelope,
    },
}

impl From<&Event> for RelayEvent {
    fn from(event: &Event) -> Self {
        match event {
            Event::Connected(address) => Self::Connected(*address),
            Event::Disconnected(reason) => Self::Disconnected(reason.to_string()),
            Event::Unreachable(address) => Self::Unreachable { address: *address, received: Instant::now() },
            Event::Gone { address, replaced } => Self::Gone {
                address: *address,
                replaced: *replaced,
                received: Instant::now(),
            },
            Event::Session(event) => Self::Session(event.clone()),
            Event::Mail {
                from,
                key,
                envelope,
            } => Self::Mail {
                from: *from,
                key: *key,
                envelope: envelope.clone(),
                received: Instant::now(),
            },
            Event::Removal {
                from,
                hinted_key,
                envelope,
            } => Self::Removal {
                from: *from,
                hinted_key: *hinted_key,
                envelope: envelope.clone(),
            },
        }
    }
}

/// A passive peer mail receiver (group chats and usage): no second relay listener or idle task.
type PeerMailReceiver = Arc<dyn Fn([u8; 32], &Envelope) + Send + Sync>;
/// How a computer reads mail beside plain JSON: files in it as bytes (`mail::BYTES`), or all of it
/// packed too (`mail::PACKED`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reads {
    Bytes,
    Packed,
}
/// How each computer reads mail, as it said since it last came: one that's back may run an earlier
/// version than before.
type TakesBytes = Arc<std::sync::Mutex<HashMap<[u8; 32], Reads>>>;
type PeerMailSlot = Arc<std::sync::OnceLock<PeerMailReceiver>>;

/// Access for the setup and engine crates to the existing connection. A handle can subscribe
/// and send, but does not keep a stopped connection or its event stream alive.
#[derive(Clone)]
pub struct RelayHandle {
    pub sender: Sender,
    events: broadcast::WeakSender<Arc<RelayEvent>>,
    /// Its events since the connection started, kept for the one reader that mustn't miss them.
    from_start: Arc<std::sync::Mutex<Option<broadcast::Receiver<Arc<RelayEvent>>>>>,
    peer_mail: PeerMailSlot,
    delivery_pending: watch::Sender<bool>,
    stay: watch::Sender<Stay>,
    takes_bytes: TakesBytes,
    open: renewal::Open,
    door: door::Door,
}

/// Why a connection stays though nobody it trusts is left.
#[derive(Clone, Default, PartialEq)]
struct Stay {
    on: bool,
    awaited: Vec<Address>,
}

impl RelayHandle {
    /// Keeps which mail came, and how far this computer's own numbers got, as Kuvo stops.
    pub async fn keep_numbers(&self) {
        self.door.close().await;
    }

    /// Only a durable message waiting here calls for the shorter reconnect interval.
    pub fn delivery_pending(&self, pending: bool) {
        self.delivery_pending.send_if_modified(|before| {
            let changed = *before != pending;
            *before = pending;
            changed
        });
    }

    /// Whether to stay connected with no other computer or paired device left to write here, and
    /// whom to look out for (`RelayEvent::Back`). Heard at once, connected or not.
    pub fn stay(&self, on: bool, awaited: Vec<Address>) {
        let next = Stay { on, awaited };
        self.stay.send_if_modified(|before| {
            let changed = *before != next;
            *before = next;
            changed
        });
    }

    pub fn subscribe(&self) -> Option<broadcast::Receiver<Arc<RelayEvent>>> {
        self.events.upgrade().map(|events| events.subscribe())
    }

    /// The events since the connection started, for the one reader that answers what other
    /// computers ask of this one: they ask as soon as they hear it, which can be before that reader
    /// is ready on a computer that has just started, and a later subscriber never sees what came
    /// before. Once; after that, as `subscribe`.
    pub fn subscribe_from_start(&self) -> Option<broadcast::Receiver<Arc<RelayEvent>>> {
        let kept = self.from_start.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        kept.or_else(|| self.subscribe())
    }

    /// Called only on authenticated peer mail, on the existing relay's receive path.
    /// The receiver must hand off any work rather than wait in that path.
    pub fn receive_peer_mail(&self, receiver: PeerMailReceiver) {
        let _ = self.peer_mail.set(receiver);
    }

    /// How a computer reads mail, as it says now. Forgotten once it's gone.
    pub fn takes_bytes(&self, key: [u8; 32], reads: Option<Reads>) {
        let mut all = self.takes_bytes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match reads {
            Some(reads) => { all.insert(key, reads); }
            None => { all.remove(&key); }
        }
    }

    /// Send a removal completion that the old identity sealed before erasure.
    /// This unpaired relay connection receives the acknowledgment for the fresh identity.
    pub async fn send_removal_completion(&self, to: Address, sealed: Vec<u8>) -> Result<(), Error> {
        const REMOVAL: &[u8] = b"kuvo-removal-v1\0";
        let valid = sealed.len() <= kuvo_wire::mail::MAX_FRAME
            && matches!(frames::read_frame(&sealed), Some((Kind::Mail, 0, body))
                if body.strip_prefix(REMOVAL).is_some_and(|body| body.len() > 32 + 32 + 16));
        if !valid {
            return Err(kuvo_wire::mail::Error::Shape.into());
        }
        self.sender
            .request(|reply| Command::RemovalCompletion(to, sealed, reply))
            .await
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("relay connection is offline")]
    Offline,
    #[error("relay closed the connection{0}")]
    Closed(String),
    #[error("relay WebSocket: {0}")]
    WebSocket(#[from] Box<tokio_tungstenite::tungstenite::Error>),
    #[error("relay welcome timed out")]
    WelcomeTimeout,
    #[error("relay returned an unexpected welcome")]
    WrongWelcome,
    #[error("computer resumed")]
    Resumed,
    #[error("{ALONE}")]
    Alone,
    #[error("relay heartbeat timed out")]
    HeartbeatTimeout,
    #[error("relay write timed out")]
    WriteTimeout,
    #[error("relay event receiver has closed")]
    EventQueue,
    #[error("relay is catching up with pending events")]
    EventBackpressure,
    #[error("session has ended or is still opening")]
    NoSession,
    #[error("invalid session message size or head")]
    Message,
    #[error("starting session: {0}")]
    Noise(#[from] kuvo_wire::noise::Failed),
    #[error("sending peer mail: {0}")]
    Mail(#[from] kuvo_wire::mail::Error),
}

enum MailRoute {
    Member,
    Removal,
}

enum Command {
    RemovalCompletion(Address, Vec<u8>, Reply<()>),
    Mail(Host, Envelope, MailRoute, Reply<()>),
    FencedMail(Host, Vec<Envelope>, Option<oneshot::Sender<()>>, bool, Reply<()>),
    Probe(Address, oneshot::Sender<()>, Reply<()>),
    Installer(Host, Vec<u8>, Reply<()>),
    Start(Host, ClientHello, Reply<Id>),
    Send(Id, session::Message, Reply<()>),
    Close(Id, Reply<()>),
    Renew(renewal::Renewal),
    Trust {
        grants: HashMap<[u8; 32], String>,
        peers: Vec<Host>,
        legacy_enrollers: Option<Vec<[u8; 32]>>,
        reply: Option<Reply<()>>,
    },
}

impl Command {
    fn offline(self, config: &mut Config) {
        match self {
            Self::Mail(_, _, _, reply)
            | Self::RemovalCompletion(_, _, reply)
            | Self::FencedMail(_, _, _, _, reply)
            | Self::Probe(_, _, reply)
            | Self::Installer(_, _, reply)
            | Self::Send(_, _, reply)
            | Self::Close(_, reply) => {
                let _ = reply.send(Err(Error::Offline));
            }
            Self::Start(_, _, reply) => {
                let _ = reply.send(Err(Error::Offline));
            }
            Self::Renew(_) => {}
            Self::Trust {
                grants,
                peers,
                legacy_enrollers,
                reply,
            } => {
                config.grants = grants;
                config.peers = peers;
                if let Some(enrollers) = legacy_enrollers {
                    config.legacy_enrollers = enrollers;
                }
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(()));
                }
            }
        }
    }
}

/// Commands can be shared by routing and peer workers. The `Relay` owns their lifetime.
#[derive(Clone)]
pub struct Sender(mpsc::Sender<Command>, mpsc::Sender<Replacement>);

type Replacement = (Config, oneshot::Sender<()>);

/// Reserve the relay before committing a replacement standalone identity.
/// Dropping the reservation leaves the socket and all keys alone.
pub struct Rotation(mpsc::OwnedPermit<Replacement>);

impl Rotation {
    pub async fn install(self, config: Config) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel();
        self.0.send((config, tx));
        rx.await.map_err(|_| Error::Offline)
    }
}

impl Sender {
    pub fn reserve_rotation(&self) -> Result<Rotation, Error> {
        self.1.clone().try_reserve_owned().map(Rotation).map_err(|_| Error::Offline)
    }

    async fn request<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, Error> {
        let (reply, result) = oneshot::channel();
        self.0
            .send(command(reply))
            .await
            .map_err(|_| Error::Offline)?;
        // (Dropped half way, the connection failing under it: unlike `Offline`, some may be out.)
        result
            .await
            .map_err(|_| Error::Closed(" while sending".into()))?
    }

    pub async fn mail(&self, to: Host, envelope: Envelope) -> Result<(), Error> {
        self.request(|reply| Command::Mail(to, envelope, MailRoute::Member, reply))
            .await
    }

    /// Mail that can wait (a chunk of a big copy, say): it goes once little else is waiting to
    /// go, so bulk never holds up the rest. It waits a few seconds at most, so it's never starved.
    pub async fn bulk_mail(&self, to: Host, envelope: Envelope) -> Result<(), Error> {
        const OTHERS_WAITING: usize = 4;
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(5);
        let until = tokio::time::Instant::now() + PATIENCE;
        while self.0.max_capacity() - self.0.capacity() > OTHERS_WAITING && tokio::time::Instant::now() < until {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        self.mail(to, envelope).await
    }

    pub(crate) async fn memory_mail(
        &self,
        to: Host,
        envelopes: Vec<Envelope>,
        failed: Option<oneshot::Sender<()>>,
    ) -> Result<(), Error> {
        self.request(|reply| Command::FencedMail(to, envelopes, failed, true, reply))
            .await
    }

    /// A durable owner request gets its own correlated relay failure, without
    /// suppressing ordinary reach observations for that computer.
    pub async fn owner_mail(
        &self,
        to: Host,
        envelopes: Vec<Envelope>,
        failed: oneshot::Sender<()>,
    ) -> Result<(), Error> {
        self.request(|reply| Command::FencedMail(to, envelopes, Some(failed), false, reply))
            .await
    }

    /// A zero-length send between the same echoes as a durable request.
    /// A peer receives no message. A missing peer yields an unreachable.
    pub(crate) async fn probe(&self, to: Address, failed: oneshot::Sender<()>) -> Result<(), Error> {
        self.request(|reply| Command::Probe(to, failed, reply)).await
    }

    pub async fn removal(&self, to: Host, envelope: Envelope) -> Result<(), Error> {
        self.request(|reply| Command::Mail(to, envelope, MailRoute::Removal, reply))
            .await
    }

    pub async fn installer(&self, to: Host, payload: Vec<u8>) -> Result<(), Error> {
        self.request(|reply| Command::Installer(to, payload, reply))
            .await
    }

    pub async fn start(&self, host: Host, hello: ClientHello) -> Result<Id, Error> {
        self.request(|reply| Command::Start(host, hello, reply))
            .await
    }

    pub async fn send(&self, id: Id, message: session::Message) -> Result<(), Error> {
        self.request(|reply| Command::Send(id, message, reply))
            .await
    }

    pub async fn close(&self, id: Id) -> Result<(), Error> {
        self.request(|reply| Command::Close(id, reply)).await
    }

    pub async fn trust(
        &self,
        grants: HashMap<[u8; 32], String>,
        peers: Vec<Host>,
    ) -> Result<(), Error> {
        self.0
            .send(Command::Trust {
                grants,
                peers,
                legacy_enrollers: None,
                reply: None,
            })
            .await
            .map_err(|_| Error::Offline)
    }

    /// Publish signed grants only after the relay owner has applied the same access decision.
    pub async fn trust_applied(
        &self,
        grants: HashMap<[u8; 32], String>,
        peers: Vec<Host>,
    ) -> Result<(), Error> {
        self.request(|reply| Command::Trust {
            grants,
            peers,
            legacy_enrollers: Some(Vec::new()),
            reply: Some(reply),
        })
        .await
    }

    /// COMPAT(2027-03-11): Apply changes from the released Mac roster, including an enroller being let go.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub async fn trust_legacy(
        &self,
        grants: HashMap<[u8; 32], String>,
        peers: Vec<Host>,
        enrollers: Vec<[u8; 32]>,
    ) -> Result<(), Error> {
        self.request(|reply| Command::Trust {
            grants,
            peers,
            legacy_enrollers: Some(enrollers),
            reply: Some(reply),
        })
        .await
    }
}

#[derive(Clone)]
pub(crate) struct Endpoint {
    pub address: Address,
    pub url: String,
    pub hello: BoxHello,
}

pub struct Relay {
    pub sender: Sender,
    pub events: mpsc::Receiver<Event>,
    handle: RelayHandle,
    pub(crate) endpoint: Endpoint,
    task: JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Relay {
    pub fn start(config: Config) -> Self {
        Self::open(config, true, None)
    }

    /// The resident's: connected only while somebody could write to this computer, which is
    /// whoever `config` trusts, or whoever `RelayHandle::stay` waits for. Alone, it sends nothing.
    /// `kept` is where it keeps which mail came (`door`).
    pub fn start_resident(config: Config, kept: Option<Arc<Messages>>) -> Self {
        Self::open(config, false, kept)
    }

    /// The resident's too, always connected: of a computer from before setups.
    pub fn start_unmanaged(config: Config, kept: Arc<Messages>) -> Self {
        Self::open(config, true, Some(kept))
    }

    fn open(config: Config, stay: bool, kept: Option<Arc<Messages>>) -> Self {
        let door = door::Door::new(kept);
        let (commands, rx) = mpsc::channel(64);
        let (events, event_rx) = mpsc::channel(128);
        let (observations, _) = broadcast::channel(128);
        let (replace, replacements) = mpsc::channel(1);
        let sender = Sender(commands, replace);
        let peer_mail = Arc::new(std::sync::OnceLock::new());
        let takes_bytes = TakesBytes::default();
        let open = renewal::Open::default();
        let (delivery_pending, pending) = watch::channel(false);
        let (stay, staying) = watch::channel(Stay { on: stay, awaited: Vec::new() });
        let resumes = kuvo_os::power::watch_resumes();
        let handle = RelayHandle {
            sender: sender.clone(),
            events: observations.downgrade(),
            from_start: Arc::new(std::sync::Mutex::new(Some(observations.subscribe()))),
            peer_mail: peer_mail.clone(),
            takes_bytes: takes_bytes.clone(),
            delivery_pending,
            stay,
            open: open.clone(),
            door: door.clone(),
        };
        let endpoint = Endpoint {
            address: address_of(&config.secret),
            url: config.url.clone(),
            hello: config.hello.clone(),
        };
        let task = tokio::spawn(
            Owner {
                traffic: traffic::Traffic::new(),
                mail_keys: MailKeys::new(&config),
                config,
                rx,
                events,
                observations,
                peer_mail,
                takes_bytes,
                pending_events: VecDeque::new(),
                sessions: Sessions::default(),
                work_queue_parts: WorkQueueParts::default(),
                minutes: still::Minutes::default(),
                quiet: Fences::default(),
                stay: staying,
                open,
                renewal: None,
                alone: None,
                back: HashMap::new(),
                door,
            }
            .run(resumes, pending, replacements),
        );
        Self {
            sender,
            events: event_rx,
            handle,
            endpoint,
            task,
        }
    }

    pub fn handle(&self) -> RelayHandle {
        self.handle.clone()
    }
}

/// Index ordinary mail by relay address. Only the historical direct SSH bootstrap
/// can have trusted keys without addresses; its fallback has one shared time budget,
/// independent of how many distinct unknown senders contact us.
struct MailKeys {
    known: HashMap<Address, [u8; 32]>,
    unaddressed: Vec<[u8; 32]>,
    next_legacy_probe: Instant,
    #[cfg(test)]
    noise_opens: usize,
}

impl MailKeys {
    fn new(config: &Config) -> Self {
        let mut keys = Self {
            known: HashMap::new(),
            unaddressed: Vec::new(),
            next_legacy_probe: Instant::now(),
            #[cfg(test)]
            noise_opens: 0,
        };
        keys.refresh(config);
        keys
    }

    fn refresh(&mut self, config: &Config) {
        let mut known: HashMap<_, _> = config
            .peers
            .iter()
            .map(|peer| (peer.address, peer.key))
            .collect();
        // COMPAT(2027-03-11): Keep a learned address for a still-trusted legacy enroller until its roster
        // names an address. Neither a removed enroller nor a replaced roster key survives.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        for (&address, &key) in &self.known {
            if config.legacy_enrollers.contains(&key)
                && !config.peers.iter().any(|peer| peer.key == key)
            {
                known.entry(address).or_insert(key);
            }
        }
        self.unaddressed = config
            .legacy_enrollers
            .iter()
            .copied()
            .filter(|key| !known.values().any(|known| known == key))
            .collect();
        self.known = known;
    }

    fn open(
        &mut self,
        from: Address,
        body: &[u8],
        local: &[u8; 32],
    ) -> Option<([u8; 32], Envelope)> {
        if let Some(key) = self.known.get(&from).copied() {
            #[cfg(test)]
            {
                self.noise_opens += 1;
            }
            return Envelope::open(body, local, &key)
                .ok()
                .map(|mail| (key, mail));
        }
        // Managed setups have no addressless keys: one lookup, no Noise opens.
        if self.unaddressed.is_empty() || Instant::now() < self.next_legacy_probe {
            return None;
        }
        self.next_legacy_probe = Instant::now() + Duration::from_secs(1);
        for (index, key) in self.unaddressed.iter().copied().enumerate() {
            #[cfg(test)]
            {
                self.noise_opens += 1;
            }
            match Envelope::open(body, local, &key) {
                Ok(mail) => {
                    self.known.insert(from, key);
                    self.unaddressed.swap_remove(index);
                    return Some((key, mail));
                }
                Err(kuvo_wire::mail::Error::Noise) => {}
                Err(_) => break,
            }
        }
        None
    }
}

struct Owner {
    traffic: traffic::Traffic,
    config: Config,
    mail_keys: MailKeys,
    rx: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
    observations: broadcast::Sender<Arc<RelayEvent>>,
    // The socket stops reading as soon as the durable event consumer is full.
    // Commands that don't open new sessions still complete, so a consumer
    // awaiting its own relay command can drain the queue. At most the current
    // input plus closures of already open sessions can accumulate here.
    pending_events: VecDeque<Event>,
    sessions: Sessions,
    work_queue_parts: WorkQueueParts,
    minutes: still::Minutes,
    quiet: Fences,
    peer_mail: PeerMailSlot,
    takes_bytes: TakesBytes,
    stay: watch::Receiver<Stay>,
    open: renewal::Open,
    renewal: Option<renewal::Said>,
    /// Since when nobody is left to write here, while still connected.
    alone: Option<Instant>,
    /// When each awaited computer was last said to be back.
    back: HashMap<Address, Instant>,
    /// Which mail may come in: each once.
    door: door::Door,
}

impl Owner {
    async fn run(
        mut self,
        mut resumes: watch::Receiver<u64>,
        mut pending: watch::Receiver<bool>,
        mut replacements: mpsc::Receiver<Replacement>,
    ) {
        // (Ends with this.)
        let mut tending = tokio::task::JoinSet::new();
        tending.spawn(self.door.clone().tend());
        self.door.ready().await;
        loop {
            // Drop the old socket (even during connect or backoff) before
            // acknowledging. Keep subscribers, never old peer/session state.
            let (config, installed) = tokio::select! {
                biased;
                Some(next) = replacements.recv() => next,
                () = self.connect_loop(&mut resumes, &mut pending) => return,
            };
            self.not_connected();
            self.config = config;
            self.mail_keys = MailKeys::new(&self.config);
            self.work_queue_parts = WorkQueueParts::default();
            self.minutes = still::Minutes::default();
            self.quiet = Fences::default();
            self.pending_events.clear();
            let ended: Vec<_> = self.sessions.reset().collect();
            let _ = installed.send(());
            for event in ended {
                if self.emit_wait(Event::Session(event)).await.is_err() { return; }
            }
            if self.emit_wait(Event::Disconnected(Error::Offline)).await.is_err() { return; }
        }
    }

    async fn connect_loop(&mut self, resumes: &mut watch::Receiver<u64>, pending: &mut watch::Receiver<bool>) {
        let mut attempts = 0;
        loop {
            if !self.needed() {
                if !self.while_alone().await {
                    return;
                }
                // (Slept and woken meanwhile: there was no connection to replace.)
                resumes.borrow_and_update();
                attempts = 0;
            }
            let url = self.config.url.clone();
            let opening = time::timeout(WELCOME_WITHIN, connect(&url, self.config.secret));
            let mut since = None;
            let opened = tokio::select! {
                biased;
                Ok(()) = resumes.changed() => Some(Ok(Err(Error::Resumed))),
                opened = self.while_offline(opening) => opened,
            };
            let reason = match opened {
                None => return,
                Some(Ok(Ok(mut socket))) => {
                    since = Some(Instant::now());
                    self.open.opened(address_of(&self.config.secret));
                    self.takes_bytes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
                    if self
                        .emit_wait(Event::Connected(address_of(&self.config.secret)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let served = tokio::select! {
                        biased;
                        Ok(()) = resumes.changed() => Err(Error::Resumed),
                        result = self.serve(&mut socket) => result,
                    };
                    self.not_connected();
                    match served {
                        Err(reason) => reason,
                        Ok(()) => return,
                    }
                }
                Some(Ok(Err(error))) => error,
                Some(Err(_)) => Error::WelcomeTimeout,
            };
            if self.events.is_closed() {
                return;
            }
            // Preserve the order of events already accepted before a socket
            // failure. While offline we still answer commands, so a full
            // consumer waiting for its own command cannot deadlock shutdown.
            while let Some(event) = self.pending_events.pop_front() {
                if self.forward_offline(event, false).await.is_err() {
                    return;
                }
            }
            let ended: Vec<_> = self.sessions.reset().collect();
            for event in ended {
                if self.emit_wait(Event::Session(event)).await.is_err() {
                    return;
                }
            }
            let resumed = matches!(reason, Error::Resumed);
            if self.emit_wait(Event::Disconnected(reason)).await.is_err() {
                return;
            }
            let healthy = since.is_some_and(|since| since.elapsed() >= Duration::from_secs(60));
            if resumed || !self.needed() {
                attempts = 0;
                continue;
            }
            let wait = next_try(&mut attempts, healthy);
            let has_delivery = *pending.borrow_and_update();
            let wait = spread(if has_delivery { wait.min(DELIVERY_RECONNECT_WITHIN) } else { wait }, has_delivery);
            tokio::select! {
                biased;
                Ok(()) = resumes.changed() => attempts = 0,
                // A new delivery while disconnected needn't wait out the idle backoff.
                () = delivery_waiting(pending), if !has_delivery => {},
                waited = self.while_offline(timer_fires::sleep(Timer::RelayReconnect, wait)) => {
                    if waited.is_none() { return; }
                }
            }
        }
    }

    /// (A renewal still waiting for its answer hears that none comes.)
    fn not_connected(&mut self) {
        self.open.closed();
        self.renewal = None;
    }

    /// Whether anyone could write to this computer. Everything `receive` takes comes from one of
    /// these: a paired device, one of your computers, or whoever `stay` is on for.
    fn needed(&self) -> bool {
        !self.config.peers.is_empty()
            || !self.config.grants.is_empty()
            || !self.config.legacy_enrollers.is_empty()
            || self.stay.borrow().on
    }

    /// Waits, not connected, until it's needed. False once the relay's owner is gone.
    async fn while_alone(&mut self) -> bool {
        while !self.needed() {
            tokio::select! {
                command = self.rx.recv() => match command {
                    Some(command) => command.offline(&mut self.config),
                    None => return false,
                },
                Ok(()) = self.stay.changed() => {}
                _ = self.events.closed() => return false,
            }
        }
        true
    }

    async fn while_offline<T>(&mut self, future: impl Future<Output = T>) -> Option<T> {
        tokio::pin!(future);
        loop {
            tokio::select! {
                result = &mut future => return Some(result),
                command = self.rx.recv() => command?.offline(&mut self.config),
                _ = self.events.closed() => return None,
            }
        }
    }

    async fn serve(&mut self, socket: &mut Socket) -> Result<(), Error> {
        let address = address_of(&self.config.secret);
        self.mail_keys.refresh(&self.config);
        self.quiet = Fences::default();
        let mut heard = Instant::now();
        // Whether it has asked the relay for a sign of life since then.
        let mut asked = false;
        let quiet = timer_fires::sleep_until(Timer::RelayHeartbeat, heard + CHECK_AFTER);
        tokio::pin!(quiet);
        self.alone = None;
        loop {
            let alone = if self.needed() { None } else { Some(*self.alone.get_or_insert_with(Instant::now)) };
            self.alone = alone;
            let paused = !self.pending_events.is_empty();
            let capacity = self.events.clone();
            tokio::select! {
                _ = self.events.closed() => return Ok(()),
                permit = capacity.reserve_owned(), if paused => {
                    let permit = permit.map_err(|_| Error::EventQueue)?;
                    let event = self.pending_events.pop_front().expect("pending relay event");
                    permit.send(event);
                }
                next = socket.next(), if !paused => {
                    let message = websocket_message(next)?;
                    // (A ping too: it comes from the relay, or from the proxy in front of it.)
                    heard = Instant::now();
                    if std::mem::take(&mut asked) {
                        quiet.set(timer_fires::sleep_until(Timer::RelayHeartbeat, heard + CHECK_AFTER));
                    }
                    match message {
                        Ws::Binary(bytes) => {
                            if let Some(relay) = frames::read_relay(&bytes) {
                                self.receive(socket, address, relay).await?;
                            }
                        }
                        Ws::Ping(_) => {
                            self.traffic.flush();
                            flush(socket).await?;
                        }
                        _ => {}
                    }
                }
                () = &mut quiet => {
                    self.traffic.flush();
                    if paused {
                        // We intentionally aren't reading while the local consumer
                        // catches up. That is not a missing sign of life, but the relay's pings
                        // go unanswered too: it hears from this computer all the same.
                        (heard, asked) = (Instant::now(), false);
                        write(socket, relay_send(&address, &[])).await?;
                    } else if heard.elapsed() >= ALIVE_FOR {
                        return Err(Error::HeartbeatTimeout);
                    } else if heard.elapsed() >= CHECK_AFTER && !asked {
                        asked = true;
                        write(socket, relay_send(&address, &[])).await?;
                    }
                    let next = heard + if asked { ALIVE_FOR } else { CHECK_AFTER };
                    quiet.set(timer_fires::sleep_until(Timer::RelayHeartbeat, next));
                }
                () = async { time::sleep_until(alone.expect("alone") + linger()).await }, if alone.is_some() => {
                    return Err(Error::Alone);
                }
                Ok(()) = self.stay.changed() => {}
                command = self.rx.recv() => {
                    let Some(command) = command else { return Ok(()) };
                    self.command(socket, command).await?;
                }
            }
        }
    }

    async fn receive(
        &mut self,
        socket: &mut Socket,
        own: Address,
        relay: FromRelay,
    ) -> Result<(), Error> {
        match relay {
            FromRelay::Deliver { from, payload } if from == own => self.quiet.echo(&payload),
            FromRelay::Deliver { from, payload } if from != own => {
                self.note_back(from);
                let Some((kind, number, body)) = frames::read_frame(&payload) else {
                    return Ok(());
                };
                if kind == Kind::Mail {
                    if number == 0 {
                        self.receive_mail(socket, from, body, payload.len()).await?;
                    }
                } else {
                    self.traffic.record("in", traffic::Kind::SESSION, payload.len());
                    let output = self.sessions.receive(
                        self.config.key,
                        from,
                        (kind, number, body),
                        &self.config.hello,
                        &self.config.grants,
                    );
                    self.output(socket, from, output).await?;
                }
            }
            FromRelay::Unreachable(address) if address != own => {
                if self.quiet.unreachable(address) {
                    return Ok(());
                }
                if let Some(event) = self.sessions.forget(address) {
                    self.emit(Event::Session(event))?;
                }
                self.forget_bytes(address);
                self.emit(Event::Unreachable(address))?;
            }
            FromRelay::Gone { address, replaced } if address != own => {
                let output = self.sessions.gone(self.config.key, address);
                self.output(socket, address, output).await?;
                self.forget_bytes(address);
                self.emit(Event::Gone { address, replaced })?;
            }
            FromRelay::Lease { at, renewed } => {
                if let Some(said) = self.renewal.take_if(|said| said.at == at) {
                    let _ = said.answer.send(renewed.map(|(expires, remaining)| renewal::Renewed { expires, remaining }));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn note_back(&mut self, from: Address) {
        const AGAIN: Duration = Duration::from_secs(30);
        if !self.stay.borrow().awaited.contains(&from)
            || self.back.get(&from).is_some_and(|at| at.elapsed() < AGAIN)
        {
            return;
        }
        self.back.retain(|_, at| at.elapsed() < AGAIN);
        self.back.insert(from, Instant::now());
        let _ = self.observations.send(Arc::new(RelayEvent::Back(from)));
    }

    async fn receive_mail(&mut self, socket: &mut Socket, from: Address, body: &[u8], frame_len: usize) -> Result<(), Error> {
        if let Some(sealed) = body.strip_prefix(INSTALLER) {
            if body.len() <= INSTALLER_LIMIT
                && self.observations.receiver_count() > 0
                && let Some((key, message)) = sealed.split_first_chunk::<32>()
                && let Ok((payload, _)) =
                    kuvo_wire::noise::open_one_way(message, &self.config.key, key, INSTALLER)
            {
                self.traffic.record("in", traffic::Kind::INSTALLER, frame_len);
                let _ = self.observations.send(Arc::new(RelayEvent::Installer {
                    from,
                    key: *key,
                    payload,
                }));
            }
            return Ok(());
        }
        if let Some((hinted_key, envelope)) = Envelope::open_removal(body, &self.config.key) {
            self.traffic.record("in", traffic::Kind::REMOVAL, frame_len);
            // (The other side may not have heard the last word yet.)
            self.alone = self.alone.map(|_| Instant::now());
            return self.emit(Event::Removal {
                from,
                hinted_key,
                envelope,
            });
        }
        let Some((key, mut envelope)) = self.mail_keys.open(from, body, &self.config.key) else {
            return Ok(());
        };
        self.traffic.record("in", traffic::kind(&envelope), frame_len);
        let numbered = door::is_numbered(&envelope);
        match self.door.enter(key, &mut envelope) {
            // Every version that numbers its mail reads it packed: known from its first mail here,
            // so what it asks for as it comes back goes packed too.
            door::Entry::Open => if numbered {
                self.takes_bytes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, Reads::Packed);
            },
            door::Entry::Shut => return Ok(()),
            door::Entry::Tell(answer) => {
                if let Ok(payload) = self.seal(&answer, &key) {
                    write(socket, relay_send(&from, &payload)).await?;
                    self.traffic.record("out", traffic::kind(&answer), payload.len());
                }
                return Ok(());
            }
        }
        if let Some(ask) = self.minutes.receive(key, &mut envelope)
            && let Ok(payload) = self.seal(&ask, &key)
        {
            write(socket, relay_send(&from, &payload)).await?;
            self.traffic.record("out", traffic::kind(&ask), payload.len());
        }
        if !self.work_queue_parts.receive(key, &mut envelope) {
            return Ok(());
        }
        let release_part = door::is_release_part(&envelope);
        let memory = is_memory(&envelope);
        // Signed export links and opening keys belong only to a live requester.
        if memory || release_part || envelope.0.contains_key("accountExportPart") {
            if memory {
                envelope.0.retain(|field, _| field == "workQueue");
            }
            // A release header/want already tells the peer projection who
            // is present. Its bounded transfer windows are consumed by
            // the authenticated mail subscribers, not the lossless
            // durable peer-list queue for every data chunk.
            let _ = self.observations.send(Arc::new(RelayEvent::Mail {
                from,
                key,
                envelope,
                received: Instant::now(),
            }));
            return Ok(());
        }
        self.emit(Event::Mail { from, key, envelope })
    }

    fn forget_bytes(&self, address: Address) {
        let gone = self.config.peers.iter().filter(|peer| peer.address == address);
        let mut all = self.takes_bytes.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for peer in gone { all.remove(&peer.key); }
    }

    fn seal(&self, envelope: &Envelope, to: &[u8; 32]) -> Result<Vec<u8>, kuvo_wire::mail::Error> {
        let envelope = self.door.numbered(envelope);
        let reads = self.takes_bytes.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(to).copied();
        match reads {
            Some(Reads::Packed) => envelope.seal_packed(&self.config.key, to),
            Some(Reads::Bytes) => envelope.seal_bytes(&self.config.key, to),
            None => envelope.seal(&self.config.key, to),
        }
    }

    async fn command(&mut self, socket: &mut Socket, command: Command) -> Result<(), Error> {
        match command {
            Command::RemovalCompletion(to, frame, reply) => {
                if !self.config.grants.is_empty() || !self.config.peers.is_empty() {
                    let _ = reply.send(Err(kuvo_wire::mail::Error::Shape.into()));
                    return Ok(());
                }
                write(socket, relay_send(&to, &frame)).await?;
                self.traffic.record("out", traffic::Kind::REMOVAL, frame.len());
                let _ = reply.send(Ok(()));
            }
            Command::Mail(host, envelope, route, reply) => {
                let sealed = match route {
                    MailRoute::Member => self.seal(&envelope, &host.key),
                    MailRoute::Removal => envelope.seal_removal(&self.config.key, &host.key),
                };
                match sealed {
                    Ok(payload) => {
                        write(socket, relay_send(&host.address, &payload)).await?;
                        let kind = match route {
                            MailRoute::Member => traffic::kind(&envelope),
                            MailRoute::Removal => traffic::Kind::REMOVAL,
                        };
                        self.traffic.record("out", kind, payload.len());
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error.into()));
                        return Ok(());
                    }
                }
                let _ = reply.send(Ok(()));
            }
            Command::Probe(to, failure, reply) => {
                let (before, after) = self.quiet.pair(to, Some(failure), false);
                let own = address_of(&self.config.secret);
                write(socket, relay_send(&own, &before)).await?;
                write(socket, relay_send(&to, &[])).await?;
                write(socket, relay_send(&own, &after)).await?;
                let _ = reply.send(Ok(()));
            }
            Command::FencedMail(host, envelopes, failure, quiet, reply) => {
                // A memory caller that stopped waiting before this command was
                // taken must not leave an immediate operation to be sent later.
                if quiet && reply.is_closed() {
                    return Ok(());
                }
                let sealed = envelopes
                    .into_iter()
                    .map(|envelope| {
                        self.seal(&envelope, &host.key)
                            .map(|payload| (traffic::kind(&envelope), payload))
                    })
                    .collect::<Result<Vec<_>, _>>();
                let sealed = match sealed {
                    Ok(sealed) => sealed,
                    Err(error) => {
                        let _ = reply.send(Err(error.into()));
                        return Ok(());
                    }
                };
                // One command owns the entire interval, so a concurrent tracked
                // send to this computer cannot consume its reach result.
                let (before, after) = self.quiet.pair(host.address, failure, quiet);
                let own = address_of(&self.config.secret);
                write(socket, relay_send(&own, &before)).await?;
                for (kind, payload) in sealed {
                    write(socket, relay_send(&host.address, &payload)).await?;
                    self.traffic.record("out", kind, payload.len());
                }
                write(socket, relay_send(&own, &after)).await?;
                let _ = reply.send(Ok(()));
            }
            Command::Installer(host, payload, reply) => {
                let result = kuvo_wire::noise::seal_one_way(
                    &payload,
                    &self.config.key,
                    &host.key,
                    INSTALLER,
                );
                let sealed = match result {
                    Ok((sealed, _)) => sealed,
                    Err(error) => {
                        let _ = reply.send(Err(error.into()));
                        return Ok(());
                    }
                };
                let key = Identity::from_bytes(self.config.key, self.config.secret).public();
                let body = [INSTALLER, &key, &sealed].concat();
                if body.len() > INSTALLER_LIMIT {
                    let _ = reply.send(Err(Error::Message));
                    return Ok(());
                }
                let frame = frames::frame(Kind::Mail, 0, &body);
                write(socket, relay_send(&host.address, &frame)).await?;
                self.traffic.record("out", traffic::Kind::INSTALLER, frame.len());
                let _ = reply.send(Ok(()));
            }
            Command::Start(host, hello, reply) => {
                if !self.pending_events.is_empty() {
                    // Starting/replacing sessions can allocate more events. A
                    // transient refusal bounds pressure without blocking a
                    // consumer that's awaiting this command.
                    let _ = reply.send(Err(Error::EventBackpressure));
                    return Ok(());
                }
                match self.sessions.initiate(self.config.key, host, hello) {
                    Ok((id, output)) => {
                        self.output(socket, id.address, output).await?;
                        let _ = reply.send(Ok(id));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error.into()));
                    }
                }
            }
            Command::Send(id, message, reply) => {
                let result = if !message.head.is_object()
                    || message
                        .body
                        .len()
                        .saturating_add(frames::sorted_json(&message.head).len() + 2)
                        > frames::MAX_MESSAGE
                {
                    Err(Error::Message)
                } else {
                    let plain = frames::encode_message(&message.head, &message.body);
                    let output = self.sessions.send(id, &plain);
                    self.send_output(socket, id, output).await?
                };
                let _ = reply.send(result);
            }
            Command::Renew(renewal) => {
                // (Not on another connection than the pass's, nor once its asker has gone on: said
                // later, it would count as said then. Nor while nothing is read here, the answer
                // neither: its asker hears so at once, and signs a request.)
                if self.open.now() == Some(renewal.connection) && !renewal.answer.is_closed() && self.pending_events.is_empty() {
                    write(socket, frames::relay_renew(&renewal.pass, renewal.at)).await?;
                    self.renewal = Some(renewal::Said { at: renewal.at, answer: renewal.answer });
                }
            }
            Command::Close(id, reply) => {
                let output = self.sessions.close(id);
                let _ = reply.send(self.send_output(socket, id, output).await?);
            }
            Command::Trust {
                grants,
                peers,
                legacy_enrollers,
                reply,
            } => {
                self.config.peers = peers;
                if let Some(enrollers) = legacy_enrollers {
                    self.config.legacy_enrollers = enrollers;
                }
                self.mail_keys.refresh(&self.config);
                self.work_queue_parts
                    .retain(|key| self.config.peers.iter().any(|peer| &peer.key == key));
                self.minutes.retain(|key| self.config.peers.iter().any(|peer| &peer.key == key));
                self.config.grants = grants;
                for id in self.sessions.revoke(&self.config.grants) {
                    let output = self.sessions.close(id);
                    self.send_output(socket, id, output).await?.ok();
                }
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(()));
                }
            }
        }
        Ok(())
    }

    async fn send_output(
        &mut self,
        socket: &mut Socket,
        id: Id,
        output: Option<Output>,
    ) -> Result<Result<(), Error>, Error> {
        if let Some(output) = output {
            self.output(socket, id.address, output).await?;
            Ok(Ok(()))
        } else {
            Ok(Err(Error::NoSession))
        }
    }

    async fn output(
        &mut self,
        socket: &mut Socket,
        to: Address,
        output: Output,
    ) -> Result<(), Error> {
        if let Some(frame) = output.frame {
            write(socket, relay_send(&to, &frame)).await?;
            self.traffic.record("out", traffic::Kind::SESSION, frame.len());
        }
        for event in output.events {
            self.emit(Event::Session(event))?;
        }
        Ok(())
    }

    fn emit(&mut self, event: Event) -> Result<(), Error> {
        if self.events.is_closed() {
            return Err(Error::EventQueue);
        }
        self.observe(&event);
        if self.pending_events.is_empty() {
            match self.events.try_send(event) {
                Ok(()) => return Ok(()),
                Err(mpsc::error::TrySendError::Full(event)) => self.pending_events.push_back(event),
                Err(mpsc::error::TrySendError::Closed(_)) => return Err(Error::EventQueue),
            }
        } else {
            self.pending_events.push_back(event);
        }
        Ok(())
    }

    async fn emit_wait(&mut self, event: Event) -> Result<(), Error> {
        self.forward_offline(event, true).await
    }

    async fn forward_offline(&mut self, event: Event, observe: bool) -> Result<(), Error> {
        let sender = self.events.clone();
        let permit = self
            .while_offline(sender.reserve_owned())
            .await
            .ok_or(Error::EventQueue)?
            .map_err(|_| Error::EventQueue)?;
        if observe {
            self.observe(&event);
        }
        permit.send(event);
        Ok(())
    }

    fn observe(&self, event: &Event) {
        if let Event::Mail { key, envelope, .. } = event
            && let Some(receive) = self.peer_mail.get()
            && (envelope.0.contains_key(crate::parts::PEER_MAIL)
                || envelope.0.contains_key(crate::parts::PEER_MAIL_PART)
                || envelope.0.contains_key("delivered"))
        {
            receive(*key, envelope);
        }
        if self.observations.receiver_count() > 0 {
            let _ = self.observations.send(Arc::new(RelayEvent::from(event)));
        }
    }
}

async fn delivery_waiting(pending: &mut watch::Receiver<bool>) {
    if pending.wait_for(|waiting| *waiting).await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn next_try(attempts: &mut u32, healthy: bool) -> Duration {
    *attempts = if healthy {
        0
    } else {
        attempts.saturating_add(1)
    };
    Duration::from_secs((1 << (*attempts).min(6)).min(60))
}

/// Part of `wait` more or less, at random, so that not all computers come back in the same second
/// after the relay restarted. One with something to deliver is only ever earlier.
fn spread(wait: Duration, has_delivery: bool) -> Duration {
    let mut random = [0; 2];
    let _ = getrandom::fill(&mut random);
    let part = f64::from(u16::from_be_bytes(random)) / 65536.0;
    if has_delivery { wait.mul_f64(1.0 - part / 2.0) } else { wait.mul_f64(0.75 + part / 2.0) + Duration::from_secs_f64(part * 3.0) }
}

async fn connect(url: &str, secret: [u8; 32]) -> Result<Socket, Error> {
    // Use an explicit TLS provider so this library works alongside another provider in the box.
    let tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .expect("ring supports the default TLS versions")
    .with_root_certificates(rustls::RootCertStore::from_iter(
        webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
    ))
    .with_no_client_auth();
    let max = frames::MAX_RELAY_PAYLOAD + 17;
    let settings = WebSocketConfig::default()
        .max_message_size(Some(max))
        .max_frame_size(Some(max));
    let (mut socket, _) = connect_async_tls_with_config(
        url,
        Some(settings),
        true,
        Some(Connector::Rustls(tls.into())),
    )
    .await
    .map_err(Box::new)?;
    probe(&socket);
    write(&mut socket, relay_hello(&secret)).await?;
    let own = address_of(&secret);
    loop {
        match websocket_message(socket.next().await)? {
            Ws::Binary(bytes) => match frames::read_relay(&bytes) {
                Some(FromRelay::Welcome(address)) if address == own => return Ok(socket),
                Some(_) => return Err(Error::WrongWelcome),
                None => {}
            },
            Ws::Ping(_) => flush(&mut socket).await?,
            _ => {}
        }
    }
}

/// (Best effort: without them the relay's pings still tell, a little later.)
fn probe(socket: &Socket) {
    let stream = match socket.get_ref() {
        MaybeTlsStream::Plain(stream) => stream,
        MaybeTlsStream::Rustls(stream) => stream.get_ref().0,
        _ => return,
    };
    let probes = socket2::TcpKeepalive::new()
        .with_time(PROBE_EVERY)
        .with_interval(PROBE_EVERY)
        .with_retries(PROBES);
    let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&probes);
}

fn websocket_message(
    next: Option<Result<Ws, tokio_tungstenite::tungstenite::Error>>,
) -> Result<Ws, Error> {
    match next {
        Some(Ok(Ws::Close(frame))) => Err(Error::Closed(
            frame
                .map(|frame| format!(" ({})", frame.code))
                .unwrap_or_default(),
        )),
        Some(Ok(message)) => Ok(message),
        Some(Err(error)) => Err(Error::WebSocket(Box::new(error))),
        None => Err(Error::Closed(String::new())),
    }
}

async fn write(socket: &mut Socket, bytes: Vec<u8>) -> Result<(), Error> {
    time::timeout(WRITE_WITHIN, socket.send(Ws::Binary(bytes.into())))
        .await
        .map_err(|_| Error::WriteTimeout)?
        .map_err(Box::new)?;
    Ok(())
}

async fn flush(socket: &mut Socket) -> Result<(), Error> {
    time::timeout(WRITE_WITHIN, socket.flush())
        .await
        .map_err(|_| Error::WriteTimeout)?
        .map_err(Box::new)?;
    Ok(())
}


#[cfg(test)]
mod mail_key_tests {
    use super::*;

    #[test]
    fn reconnects_are_spread_and_never_later_with_something_to_deliver() {
        let waits = |wait, delivery| (0..200).map(|_| spread(Duration::from_secs(wait), delivery)).collect::<Vec<_>>();
        let within = |waits: &[Duration], from: f64, to: f64| waits.iter().all(|wait| (from..=to).contains(&wait.as_secs_f64()));
        let (first, long, delivers) = (waits(1, false), waits(60, false), waits(5, true));
        assert!(within(&first, 0.75, 4.25) && within(&long, 45.0, 78.0) && within(&delivers, 2.5, 5.0));
        for some in [&first, &long, &delivers] {
            let (low, high) = (some.iter().min().unwrap(), some.iter().max().unwrap());
            assert!(high.as_secs_f64() - low.as_secs_f64() > 1.0, "{low:?} to {high:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_address_flood_does_no_roster_key_work_and_legacy_probes_are_bounded() {
        let public = |key| Identity::from_bytes(key, [0; 32]).public();
        let local = [11; 32];
        let peer = [12; 32];
        let mut config = Config {
            url: String::new(),
            secret: [21; 32],
            key: local,
            hello: BoxHello {
                v: 1, kind: session::ComputerKind::Machine, name: String::new(),
                app: String::new(), engine: None,
            },
            grants: HashMap::new(),
            peers: (80..145).map(|marker| Host {
                key: public([marker; 32]), address: [marker; 16],
            }).collect(),
            legacy_enrollers: vec![],
        };
        let mut keys = MailKeys::new(&config);
        for marker in 1..64 {
            assert!(keys.open([marker; 16], &[marker; 64], &local).is_none());
        }
        assert_eq!(keys.noise_opens, 0);
        let mail = Envelope(serde_json::json!({"at":42}).as_object().unwrap().clone());
        let sealed = mail.seal(&[80; 32], &public(local)).unwrap();
        let (_, _, body) = frames::read_frame(&sealed).unwrap();
        assert_eq!(keys.open([80; 16], body, &local), Some((public([80; 32]), mail.clone())));
        assert_eq!(keys.noise_opens, 1);

        config.peers.clear();
        config.legacy_enrollers = vec![public(peer)];
        keys.refresh(&config);
        assert!(keys.open([1; 16], &[0; 64], &local).is_none());
        assert_eq!(keys.noise_opens, 2);
        for marker in 2..64 {
            assert!(keys.open([marker; 16], &[marker; 64], &local).is_none());
        }
        assert_eq!(keys.noise_opens, 2, "a shared budget, not one per unknown address");
        time::advance(Duration::from_secs(1)).await;
        let sealed = mail.seal(&peer, &public(local)).unwrap();
        let (_, _, body) = frames::read_frame(&sealed).unwrap();
        assert_eq!(keys.open([12; 16], body, &local), Some((public(peer), mail.clone())));
        assert_eq!(keys.open([12; 16], body, &local), Some((public(peer), mail)));
        assert_eq!(keys.noise_opens, 4, "the learned address no longer needs the probe");
    }
}
