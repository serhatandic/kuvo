//! The resident owns peer copies, independently from local engine state. Readers subscribe to
//! immutable views. Loading the kept copies precedes publishing the first view.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, btree_map::Entry},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

pub use kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemSandboxBotStatus as RentalSaid;
use kuvo_protocol::routes::types::{
    GetKuvoComputersStatus200ComputersItemAtWorkItem, GetKuvoComputersStatus200FleetUpdate,
    GetKuvoComputersStatus200ComputersItemReach as ComputerReach,
    GetKuvoComputersStatus200ComputersItemSandbox as Rental,
    GetKuvoComputersStatus200ComputersItemSandboxState as RentalState,
    PostKuvoUpdateRetryStatus202 as FleetRow,
};
use kuvo_protocol::{later, routes::KNOWS};
use kuvo_store::files::{FileStamp, file_stamp};
use kuvo_wire::{
    keys::{Host, encode},
    mail::{Envelope, MAX_PLAINTEXT},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

use crate::{
    activity,
    devices::{Devices, LegacyRoster},
    directory::{
        AgentKind, AnnouncedAgent, Announcement, Announcements, ComputerKey, Owner, Ownership,
        PreparedRelease, RecordScope, Roster, UpdateFacts, owned_digest,
    },
    kept,
    lists::{self, Computer, Lists, Local},
    notices::{self, History},
    ownership::{WakeStatus, Wakes},
    parts::{self, Part, Parts},
    reach::{Millis, Reach, Standing, UpdatePresence},
    relay::{self, Relay},
    relay_routes, remote_work,
};
mod announced;
pub mod read_marks;
mod view;
pub use view::{SETUP_ANALYTICS, SETUP_CHANGES_ONCE, SETUP_CHOICES, SETUP_INSTRUCTIONS, SETUP_INSTRUCTIONS_IMPORT, SETUP_PRIMARY_BOT, SETUP_QUEUE_USE, SETUP_START, SETUP_SUBAGENTS, SETUP_USAGE_NOTICES};
pub use view::*;
pub use announced::CHANGES as ANNOUNCED_CHANGES;
mod publish;
mod delta;
mod word;
mod archives;
mod copy_changes;
#[cfg(test)]
mod later_tests;
pub const LIST_DELTA_FEATURE: &str = delta::FEATURE;
/// A personal computer that durably acknowledges delivery of rental places.
pub const RENTAL_PLACES: &str = "rental.places";
use publish::*;

const LIST_FILE: &str = "lists-v1.json";
const NOTICE_FILE: &str = "notices-v1.json";
const MODELS_FILE: &str = "models-v1.json";
/// How long a list of models asked for may take, before it's asked for again.
const MODELS_ASKED: Millis = 60_000;
/// A copy asked for isn't asked for again while it's on its way, for as long.
const COPY_ASKED: Millis = 60_000;
pub const ARCHIVE_FEATURE: &str = "line.merged-archives";

pub type ArchiveGroup = kuvo_protocol::routes::types::GetKuvoSettingsSectionStatus200GroupsItem;
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Archives {
    #[serde(deserialize_with = "later::field")]
    pub groups: Vec<ArchiveGroup>,
}

/// The rented computers this box's account knows of, by key, as the account service last said.
/// Known only on the computer that holds the account; elsewhere a rental is known by what it says.
pub type RentalPlans = BTreeMap<ComputerKey, RentalPlan>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RentalPlan {
    state: RentalState,
    /// The service confirmed it's asleep now, not only out of reach.
    sleeping: bool,
}

impl RentalPlan {
    pub fn of(rental: &Rental) -> Self {
        Self { state: rental.state, sleeping: rental.sleeping == Some(true) }
    }

    /// Ready or running: on standby it wakes by itself. Paused, ended, failed or still being made,
    /// it's away like any other computer.
    pub fn live(self) -> bool {
        matches!(self.state, RentalState::Ready | RentalState::Live | RentalState::RenewalFailed)
    }

    /// What's said while this rented computer (`name`) stands as `reach`, by its bots and by
    /// group chats alike: that it's being woken, or asleep. None where neither is known, so
    /// it's away like any other. `wake` is [`Reader::wake_status`].
    pub(crate) fn said(self, reach: ComputerReach, wake: Option<WakeStatus>, name: &str) -> Option<RentalSaid> {
        if reach == ComputerReach::Connected || self.state == RentalState::Ended {
            return None;
        }
        if let Some(waking) = wake.filter(|wake| *wake != WakeStatus::Retry) {
            return Some(RentalSaid { asleep: false, words: waking.words(name).1 });
        }
        // Standby promises automatic wake even for an unexplained drop. Only confirmed
        // sleep replaces the unreachable state.
        (reach == ComputerReach::Away && self.live() && self.sleeping)
            .then(|| RentalSaid { asleep: true, words: format!("Asleep on {name}") })
    }
}

#[derive(Clone, Debug)]
pub struct RemoteArchives {
    pub computer: Computer,
    pub standing: Standing,
    pub copy: Arc<Archives>,
}
const COPY_HEARTBEAT: Duration = Duration::from_secs(60);
/// How soon ending moves' notices is tried again after it couldn't be saved.
const EXPIRY_RETRY: Duration = Duration::from_secs(1);
const HEARD_EVERY: Millis = 300_000;

/// What another computer last said of one thing, whole.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Copy<T> {
    pub at: Millis,
    pub seen: Millis,
    /// The Kuvo that read it, where it couldn't read all of it: a later one asks for it again, once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
    /// Exactly what was said, where `value` holds less: what confirms it and changes it is
    /// compared with this, so a computer with a later Kuvo needn't send all of it again.
    #[serde(skip)]
    said: Option<Arc<[u8]>>,
    #[serde(flatten)]
    pub value: T,
}

/// What's kept of each other computer, read whatever Kuvo it runs.
pub(crate) trait Said: Serialize + PartialEq + Sized {
    /// Whether it's confirmed and changed by its exact bytes (`copyDigest`, `copy_delta`).
    const BY_BYTES: bool;
    fn read(said: &Value) -> Result<Self, serde_json::Error>;
}

impl Said for Lists {
    const BY_BYTES: bool = false;
    fn read(said: &Value) -> Result<Self, serde_json::Error> {
        Self::deserialize(said)
    }
}

impl Said for Archives {
    const BY_BYTES: bool = true;
    fn read(said: &Value) -> Result<Self, serde_json::Error> {
        Self::deserialize(said)
    }
}

impl Said for History {
    const BY_BYTES: bool = true;
    fn read(said: &Value) -> Result<Self, serde_json::Error> {
        later::told(said)
    }
}

impl<T: Said> Copy<T> {
    #[cfg(test)]
    pub(crate) fn new(at: Millis, seen: Millis, value: T) -> Self {
        Self { at, seen, short: None, said: None, value }
    }

    /// `said`, without its times.
    fn read(at: Millis, seen: Millis, said: &Value) -> Option<Self> {
        let (value, partly) = later::partly(|| T::read(said));
        let value = value.ok()?;
        let (mut short, mut whole) = (None, None);
        if T::BY_BYTES {
            let bytes = serde_json::to_vec(said).ok()?;
            whole = (serde_json::to_vec(&value).ok()? != bytes).then(|| bytes.into());
        } else if partly {
            short = Some(KNOWS.to_owned());
        }
        Some(Self { at, seen, short, said: whole, value })
    }

    fn bytes(&self) -> Option<Arc<[u8]>> {
        self.said.clone().or_else(|| Some(serde_json::to_vec(&self.value).ok()?.into()))
    }

    fn load(path: &Path) -> Option<Self> {
        Self::of(kept::read(path)?)
    }

    fn of(mut kept: Map<String, Value>) -> Option<Self> {
        let (at, seen) = (kept.get("at")?.as_i64()?, kept.get("seen")?.as_i64()?);
        let short = kept.get("short").and_then(Value::as_str).map(str::to_owned);
        kept.retain(|name, _| !matches!(name.as_str(), "at" | "seen" | "short"));
        let copy = Self::read(at, seen, &Value::Object(kept))?;
        Some(Self { short: short.or(copy.short.clone()), ..copy })
    }

    fn keep(&self, path: &Path) -> io::Result<()> {
        let Some(said) = &self.said else { return kept::write(path, self) };
        kept::write(path, &self.timed(said)?)
    }

    fn timed(&self, said: &[u8]) -> io::Result<Map<String, Value>> {
        let mut whole = serde_json::from_slice::<Map<String, Value>>(said)?;
        whole.insert("at".into(), self.at.into());
        whole.insert("seen".into(), self.seen.into());
        Ok(whole)
    }

    fn whole(&self) -> io::Result<Map<String, Value>> {
        self.timed(&self.bytes().ok_or(io::ErrorKind::InvalidData)?)
    }
}

pub type Clock = Arc<dyn Fn() -> Millis + Send + Sync>;

pub use kuvo_store::now_ms as system_clock;

/// The setup and queue owners supply the last position to check. These
/// hints never authorize a write or acknowledge a delivery.
#[derive(Default)]
struct Heartbeat {
    /// Which value of the usage switch this main computer keeps: its term and place in it.
    usage: Option<(u64, u64)>,
    documents: Option<String>,
    queue: Option<QueueRevision>,
}

/// What the main computer's queue is at (its check), for the computers that were sent all of it.
pub struct QueueRevision {
    pub check: String,
    pub members: BTreeSet<ComputerKey>,
}

#[derive(Clone)]
pub struct Reader {
    heartbeat: Arc<Mutex<Heartbeat>>,
    views: watch::Receiver<Arc<View>>,
    agent_mail: watch::Receiver<AgentMail>,
    clock: Clock,
    pub(crate) run: Arc<PathBuf>,
    /// The rented computers being woken, for everything that says how one stands.
    pub(crate) wakes: Wakes,
}

impl Reader {
    /// What group chats say of a rented computer that isn't answering, as its bots do.
    pub fn rental_said(&self, key: &ComputerKey, name: &str) -> Option<RentalSaid> {
        let view = self.view();
        let plan = view.rental_plans.as_ref()?.get(key)?;
        plan.said(crate::routes::peer_reach(&view, key, self.now()).0, self.wake_status(*key), name)
    }

    pub fn confirm_queue(&self, revision: Option<QueueRevision>) {
        self.heartbeat.lock().unwrap().queue = revision;
    }

    /// The setup's usage switch as this computer keeps it as the main one, said along with its
    /// next announcements: another computer sends nothing until it knows it has that one.
    pub fn tell_usage(&self, usage: Option<(u64, u64)>) {
        self.heartbeat.lock().unwrap().usage = usage;
    }

    pub fn confirm_documents(&self, revision: Option<String>) -> Option<String> {
        std::mem::replace(&mut self.heartbeat.lock().unwrap().documents, revision)
    }

    #[cfg(test)]
    pub(crate) fn with_delivery_socket(mut self, connected: bool) -> Self {
        let mut view = (*self.view()).clone();
        view.relay_connected = connected;
        self.views = watch::channel(Arc::new(view)).1;
        self
    }

    pub fn view(&self) -> Arc<View> {
        self.views.borrow().clone()
    }
    pub fn now(&self) -> Millis {
        (self.clock)()
    }
    pub async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        self.views.changed().await
    }
    /// A reader whose `changed()` waits for a view change published after this call, not one
    /// this reader already missed. Each loop that waits keeps one of its own across its waits: a
    /// change is seen once by each, and one cloned anew for every wait returns the same missed
    /// change again and again.
    pub fn watch(&self) -> Self {
        let mut watch = self.clone();
        watch.views.mark_unchanged();
        watch
    }

    /// The view changed, or what this computer has told the others of its agents did (which
    /// letters wait on: the view isn't told again when only that changed). Over only when the view
    /// is: what was told stops with the relay, while the view goes on.
    pub(crate) async fn changed_or_agents_told(&mut self) -> Result<(), watch::error::RecvError> {
        let (views, agent_mail) = (&mut self.views, &mut self.agent_mail);
        tokio::select! {
            changed = views.changed() => changed,
            () = async {
                if agent_mail.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            } => Ok(()),
        }
    }

    /// The release announcement must be queued before we send work admitted by it.
    /// Otherwise the remote box may still be fencing the returning bridge.
    pub(crate) fn work_announced_to(&self, peer: &ComputerKey) -> bool {
        let view = self.view();
        view.bridge.is_none()
            || self
                .agent_mail
                .borrow()
                .get(peer)
                .is_some_and(|sent| sent.work_ready)
    }

    /// Whether this computer's agent publication named the sender to this peer.
    pub(crate) fn agent_sent_to(&self, peer: &ComputerKey, session: &str) -> Option<bool> {
        let sent = self.agent_mail.borrow();
        let list = sent.get(peer)?;
        if list.sessions.contains(session) {
            Some(true)
        } else {
            list.complete.then_some(false)
        }
    }
}

type AgentMail = BTreeMap<ComputerKey, SentAgents>;

#[derive(PartialEq, Eq)]
struct SentAgents {
    sessions: Arc<BTreeSet<String>>,
    complete: bool,
    work_ready: bool,
}

impl SentAgents {
    /// Whether work or a letter may be waiting for that computer to be told more than it was.
    fn lacks(&self, sessions: &BTreeSet<String>, complete: bool, work_ready: bool) -> bool {
        !sessions.is_subset(&self.sessions) || complete && !self.complete || work_ready && !self.work_ready
    }
}

enum Change {
    Update(Arc<UpdatePublication>),
    Versions(LocalVersions, oneshot::Sender<()>),
    Local(Arc<Local>, oneshot::Sender<()>),
    QueueWaiting(Arc<lists::QueueWaiting>),
    RefreshNotices,
    RefreshAfterWake,
    FollowAsks(kuvo_agents::session_runs::NoticeRequests, oneshot::Sender<()>),
    Bell(notices::Action, oneshot::Sender<io::Result<()>>),
    Archives(Arc<Archives>),
    RentalPlans(Arc<RentalPlans>),
    ReadMarks(ComputerKey, read_marks::Edit, oneshot::Sender<Result<u64, kuvo_server::Refusal>>),
    PlanHint(Option<String>),
    Dispatch(kuvo_server::Dispatcher),
    WorkCalls,
    TransferWorker,
    AgentMoves,
    SubmissionRecovery,
    ConversationSearch,
    SearchCopies(BTreeMap<String, Millis>),
    SetupRosters(watch::Receiver<Option<Arc<Roster>>>),
    ReachAgain(ComputerKey, oneshot::Sender<bool>),
}

/// Tells the other computers that this one takes their calls (see `attach_work_later`).
pub struct WorkReady(mpsc::Sender<Change>);

impl WorkReady {
    pub async fn announce(self) -> io::Result<()> {
        self.0
            .send(Change::WorkCalls)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "Peer resident stopped"))
    }
}

/// Asks the resident to reach a computer that's away again (Connect).
#[derive(Clone)]
pub struct ReachAgain(mpsc::Sender<Change>);

impl ReachAgain {
    /// A cached remote read can try again in the background without waiting.
    pub fn ask(&self, key: ComputerKey) -> bool {
        let (done, _) = oneshot::channel();
        self.0.try_send(Change::ReachAgain(key, done)).is_ok()
    }

    /// A successful explicit Connect means the connecting row is published.
    pub async fn ask_and_wait(&self, key: ComputerKey) -> bool {
        let (done, answer) = oneshot::channel();
        if self.0.try_send(Change::ReachAgain(key, done)).is_err() {
            return false;
        }
        answer.await.unwrap_or(false)
    }
}

struct PublishedViews {
    heartbeat: Arc<Mutex<Heartbeat>>,
    views: watch::Sender<Arc<View>>,
    sent_agents: watch::Sender<AgentMail>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeUpdate {
    pub recipients: BTreeSet<ComputerKey>,
    pub facts: UpdateFacts,
}

pub struct BridgeAdmission {
    pub release: PreparedRelease,
    pub local_trial: bool,
}

/// The local row's installed versions and the desktop's private update check.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct LocalVersions {
    pub version: Option<String>,
    pub running: Option<String>,
    pub app_check: Option<String>,
    pub is_mac: bool,
}

#[derive(Default, PartialEq)]
pub struct UpdatePublication {
    pub facts: UpdateFacts,
    pub bridge: Option<BridgeUpdate>,
    pub local_row: Option<FleetRow>,
    pub peer_rows: BTreeMap<ComputerKey, FleetRow>,
    pub summary: Option<GetKuvoComputersStatus200FleetUpdate>,
}

pub struct ResidentPeers {
    reader: Reader,
    changes: mpsc::Sender<Change>,
    relay: Option<relay::RelayHandle>,
    work_task: Option<JoinHandle<()>>,
    transfers: Option<(crate::moves::Handle, JoinHandle<()>)>,
    move_waiting: watch::Sender<Arc<BTreeSet<String>>>,
    letters: Option<JoinHandle<()>>,
    task: JoinHandle<()>,
}

impl Drop for ResidentPeers {
    fn drop(&mut self) {
        if let Some(work) = &self.work_task {
            work.abort();
        }
        if let Some((_, transfers)) = &self.transfers {
            transfers.abort();
        }
        if let Some(letters) = &self.letters {
            letters.abort();
        }
        self.task.abort();
    }
}

impl ResidentPeers {
    /// `roster` is the accepted setup view. The caller owns enrollment and validates membership.
    pub async fn start(
        home: &Path,
        roster: Roster,
        relay: Option<Relay>,
        devices: Option<Devices>,
        clock: Clock,
    ) -> io::Result<Self> {
        Self::start_with_bridge(home, roster, relay, devices, clock, None, &[], false, false).await
    }

    /// `served`: what this computer's `kuvo/info` serves, which its other computers judge it by.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_with_bridge(
        home: &Path,
        roster: Roster,
        relay: Option<Relay>,
        devices: Option<Devices>,
        clock: Clock,
        bridge: Option<BridgeAdmission>,
        served: &[&'static str],
        wait_for_notice_asks: bool,
        wait_for_routes: bool,
    ) -> io::Result<Self> {
        kuvo_os::ssh_address::Destinations::prepare().await;
        let run = home.join("run");
        let files = Arc::new(run.clone());
        let endpoint = relay.as_ref().map(|relay| Arc::new(relay.endpoint.clone()));
        let mut resident =
            tokio::task::spawn_blocking(move || Resident::load(run, roster, endpoint))
                .await?;
        resident.view.bridge = bridge.map(Arc::new);
        resident.view.served = served.into();
        if !served.contains(&"work-queue") {
            // Peer-only residents have no Work Queue service to wait for.
            resident.view.queue_waiting = Some(Arc::default());
        }
        resident.view.awaiting_live_requests = wait_for_notice_asks;
        let (publish, views) = watch::channel(Arc::new(resident.view.clone()));
        let (sent_agents, agent_mail) = watch::channel(AgentMail::new());
        let (changes, change_rx) = mpsc::channel(16);
        let (move_waiting, waiting_updates) = watch::channel(resident.view.move_waiting.clone());
        let handle = relay.as_ref().map(Relay::handle);
        resident.told_by.clone_from(&handle);
        let heartbeat = Arc::default();
        let task = tokio::spawn(resident.run(
            relay,
            devices,
            PublishedViews {
                heartbeat: Arc::clone(&heartbeat),
                views: publish,
                sent_agents,
            },
            change_rx,
            waiting_updates,
            clock.clone(),
            wait_for_routes,
        ));
        Ok(Self {
            reader: Reader {
                heartbeat,
                views,
                agent_mail,
                clock,
                run: files,
                wakes: Wakes::default(),
            },
            changes,
            relay: handle,
            work_task: None,
            transfers: None,
            move_waiting,
            letters: None,
            task,
        })
    }

    pub fn relay_handle(&self) -> Option<relay::RelayHandle> {
        self.relay.clone()
    }

    /// Enable remote work on this resident's relay once the session engine is available.
    pub async fn attach_work(
        &mut self,
        work: Arc<dyn crate::calls::RemoteWork>,
    ) -> io::Result<remote_work::WorkHandle> {
        let (handle, ready) = self.attach_work_later(work)?;
        ready.announce().await?;
        Ok(handle)
    }

    /// Enable remote work on this resident's relay, told to the other computers only by the
    /// returned `WorkReady` once `work` takes calls: told before, a call that came at once (to a
    /// computer just woken for it) would be put off as it starts, and tried again only later.
    pub fn attach_work_later(
        &mut self,
        work: Arc<dyn crate::calls::RemoteWork>,
    ) -> io::Result<(remote_work::WorkHandle, WorkReady)> {
        if self.work_task.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Remote work already attached",
            ));
        }
        let relay = self.relay_handle().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "Remote work requires the resident relay",
            )
        })?;
        let (handle, task) = remote_work::start(self.reader(), relay, work)?;
        self.work_task = Some(task);
        Ok((handle, WorkReady(self.changes.clone())))
    }

    pub fn reach_again(&self) -> ReachAgain {
        ReachAgain(self.changes.clone())
    }

    pub fn reader(&self) -> Reader {
        self.reader.clone()
    }

    /// Attach the session engine to the resident's move worker. The worker
    /// keeps its transfer state after the initiating request disconnects.
    pub async fn attach_moves(
        &mut self,
        engine: kuvo_engine::Engine,
        ownership: crate::ownership::Handle,
    ) -> io::Result<()> {
        let Some(relay) = self.relay_handle() else {
            return Ok(());
        };
        self.changes
            .send(Change::TransferWorker)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "Peer resident stopped"))?;
        self.transfers = Some(crate::moves::start(
            self.reader(),
            relay.clone(),
            engine.clone(),
            ownership.clone(),
            self.move_waiting.clone(),
        )?);
        self.letters = Some(crate::letters::start(
            self.reader(),
            relay,
            engine,
            ownership,
        )?);
        Ok(())
    }

    pub async fn bind_agent_moves(&self, agents:crate::moves::AgentMoves)->io::Result<()> {
        if let Some((moves,_))=&self.transfers {
            moves.bind_agents(agents);
            self.changes.send(Change::AgentMoves).await.map_err(|_|io::Error::new(io::ErrorKind::BrokenPipe,"Peer resident stopped"))?;
        }
        Ok(())
    }

    pub fn register_moves(
        &self,
        registry: &mut kuvo_server::Registry,
        engine: kuvo_engine::Engine,
    ) {
        if let Some((moves, _)) = &self.transfers {
            crate::moves::register_start(registry, &self.reader, moves.clone(), engine);
        }
    }

    pub async fn dispatch_with(&self, dispatcher: kuvo_server::Dispatcher) {
        let _ = self.changes.send(Change::Dispatch(dispatcher)).await;
    }

    /// Advertise submission recovery once the engine has connected its owner handler.
    pub async fn advertise_engine_submissions(&self) -> io::Result<()> {
        self.changes
            .send(Change::SubmissionRecovery)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "Peer resident stopped"))
    }

    pub async fn search_copies(&self, copies: BTreeMap<String, Millis>) {
        let _ = self.changes.send(Change::SearchCopies(copies)).await;
    }

    pub async fn advertise_conversation_search(&self) -> io::Result<()> {
        self.changes
            .send(Change::ConversationSearch)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "Peer resident stopped"))
    }

    /// Track the roster handed down by setup authority after a durable membership or epoch change.
    pub async fn follow_setup_roster(&self, rosters: watch::Receiver<Option<Arc<Roster>>>) {
        let _ = self.changes.send(Change::SetupRosters(rosters)).await;
    }

    /// This computer's own lists, taken in: back once its readers' view has them.
    pub async fn local(&self, local: Local) {
        let (done, taken) = oneshot::channel();
        if self
            .changes
            .send(Change::Local(Arc::new(local), done))
            .await
            .is_ok()
        {
            let _ = taken.await;
        }
    }

    pub async fn queue_waiting(&self, waiting: lists::QueueWaiting) {
        let _ = self.changes.send(Change::QueueWaiting(Arc::new(waiting))).await;
    }

    pub async fn archives(&self, copy: Archives) {
        let _ = self.changes.send(Change::Archives(Arc::new(copy))).await;
    }

    pub async fn plan_hint(&self, digest: Option<String>) {
        let _ = self.changes.send(Change::PlanHint(digest)).await;
    }

    /// The rented computers' plans as this box's account last said them (`RentalPlans`).
    pub async fn rental_plans(&self, plans: RentalPlans) {
        let _ = self.changes.send(Change::RentalPlans(Arc::new(plans))).await;
    }

    /// Read the latest durable notices on the resident's own task, so a delayed refresh
    /// cannot overwrite a newer acknowledgement (or ordinary notice).
    pub async fn refresh_notices(&self) {
        let _ = self.changes.send(Change::RefreshNotices).await;
    }

    /// A rental's warm resume may preserve an old relay socket. Ask for fresh signed release
    /// announcements rather than waiting for the ordinary minute heartbeat.
    pub async fn refresh_after_wake(&self) {
        let _ = self.changes.send(Change::RefreshAfterWake).await;
    }

    /// Use the native resident's current asks, not a history of answered events.
    /// On return the first view already filters local answered/cancelled questions.
    pub async fn follow_notice_asks(&self, asks: kuvo_agents::session_runs::NoticeRequests) -> io::Result<()> {
        let unavailable = || io::Error::new(io::ErrorKind::NotConnected, "The notice list is not running.");
        let (done, updated) = oneshot::channel();
        self.changes.send(Change::FollowAsks(asks, done)).await.map_err(|_| unavailable())?;
        updated.await.map_err(|_| unavailable())
    }

    pub fn register_bell(&self, registry: &mut kuvo_server::Registry) {
        use kuvo_protocol::routes::{
            post_kuvo_setup_notices_seen as seen,
            post_kuvo_setup_notices_dismiss as dismiss,
            post_kuvo_setup_notices_clear as clear,
        };
        use kuvo_server::{Access, RouteReply, Refusal};

        async fn save(changes: mpsc::Sender<Change>, action: notices::Action) -> Result<(), Refusal> {
            let refused = || Refusal::new(http::StatusCode::SERVICE_UNAVAILABLE, "Could not save the notifications.");
            let (done, result) = oneshot::channel();
            changes.send(Change::Bell(action, done)).await.map_err(|_| refused())?;
            result.await.map_err(|_| refused())?.map_err(|error| {
                eprintln!("Saving bell state: {error}");
                refused()
            })
        }

        let changes = self.changes.clone();
        registry.register::<seen::Spec, _, _>(Access::DesktopOrPaired, move |call| {
            let changes = changes.clone();
            async move {
                save(changes, notices::Action::Seen(call.body.ids)).await?;
                Ok(RouteReply::json::<200>(seen::Status200 {}))
            }
        });
        let changes = self.changes.clone();
        registry.register::<dismiss::Spec, _, _>(Access::DesktopOrPaired, move |call| {
            let changes = changes.clone();
            async move {
                save(changes, notices::Action::Dismiss(call.body.ids)).await?;
                Ok(RouteReply::json::<200>(dismiss::Status200 {}))
            }
        });
        let changes = self.changes.clone();
        registry.register::<clear::Spec, _, _>(Access::DesktopOrPaired, move |_| {
            let changes = changes.clone();
            async move {
                save(changes, notices::Action::Clear).await?;
                Ok(RouteReply::json::<200>(clear::Status200 {}))
            }
        });
    }

    pub async fn announce_versions(&self, versions: LocalVersions) -> io::Result<()> {
        let (done, published) = oneshot::channel();
        let unavailable = || {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "The computer list is not running.",
            )
        };
        self.changes
            .send(Change::Versions(versions, done))
            .await
            .map_err(|_| unavailable())?;
        published.await.map_err(|_| unavailable())
    }

    pub async fn announce_update(&self, update: Arc<UpdatePublication>) {
        let _ = self.changes.send(Change::Update(update)).await;
    }
}

/// When each copy that's only confirmed again was last saved with that time: a restart may know it
/// a few minutes late, and the minute's mail saves nothing.
#[derive(Default)]
struct HeardKept(BTreeMap<(ComputerKey, &'static str), Millis>);

impl HeardKept {
    /// Whether the time goes to the disk now. `before`: what the copy here said.
    fn due(&mut self, copy: (ComputerKey, &'static str), before: Millis, now: Millis) -> bool {
        let kept = self.0.entry(copy).or_insert(before);
        // (Also with the clock set back.)
        let due = !(0..HEARD_EVERY).contains(&now.saturating_sub(*kept));
        if due { *kept = now; }
        due
    }
}

struct Resident {
    heard_kept: HeardKept,
    copy_changes: copy_changes::CopyChanges,
    run: PathBuf,
    /// Told which computers read files as bytes, before anything answers them.
    told_by: Option<relay::RelayHandle>,
    move_files: Option<FileStamp>,
    view: View,
    /// The others' announcements as they came, for what changes in one.
    agents_told: BTreeMap<ComputerKey, word::Word>,
    announced_kept: announced::Kept,
    list_parts: BTreeMap<ComputerKey, Parts>,
    list_journals: delta::Journals,
    notice_parts: BTreeMap<ComputerKey, Parts>,
    bell_parts: BTreeMap<ComputerKey, Parts>,
    // The saved bell is a merge, so no sender revision survives a restart.
    bell_revisions: BTreeMap<ComputerKey, Millis>,
    archive_parts: BTreeMap<ComputerKey, Parts>,
    activity_parts: BTreeMap<ComputerKey, activity::Receiving>,
    model_parts: BTreeMap<ComputerKey, Parts>,
    /// The list of models each was asked for last, by its fingerprint, and when.
    models_asked: BTreeMap<ComputerKey, (String, Millis)>,
    copies_asked: BTreeMap<(ComputerKey, &'static str), Millis>,
    move_parts: crate::moves::transfer::Receiving,
}

impl Resident {
    fn load(
        run: PathBuf,
        roster: Roster,
        endpoint: Option<Arc<relay::Endpoint>>,
    ) -> Self {
        prune_copies(&run, &roster);
        let mut lists = read_copies(&run, &roster, LIST_FILE);
        let mut list_journals = delta::Journals::default();
        list_journals.replay(&run, &mut lists);
        for copy in lists.values_mut().filter(|copy| copy.short.as_deref().is_some_and(|by| by != KNOWS)) {
            // An earlier Kuvo here read it in part: at no revision, the next check asks for it whole.
            Arc::make_mut(copy).at = 0;
        }
        let mut copy_changes = copy_changes::CopyChanges::default();
        let notice_copies = copy_changes.read(&run, &roster, NOTICE_FILE);
        let bell_marks = notices::Marks::load(&run).unwrap_or_else(|error| {
            eprintln!("Reading bell state: {error}");
            Default::default()
        });
        let archive_copies = archives::read(&run, &roster);
        let models = roster
            .members
            .iter()
            .filter_map(|peer| Some((peer.key, Arc::new(kept::read(&copy_path(&run, &peer.key, MODELS_FILE))?))))
            .collect();
        let activities = roster
            .members
            .iter()
            .filter_map(|peer| Some((peer.key, Arc::new(activity::load(&run, &peer.key)?))))
            .collect();
        // (Until this computer's own list is handed over, as it's read now.)
        let local = Local {
            from_last_run: true,
            ..Local::load(&run)
        };
        let (announced, announced_kept) = announced::read(&run);
        let agents_told = roster.members.iter()
            .map(|peer| (peer.key, word::Word::read(&copy_path(&run, &peer.key, word::FILE))))
            .collect();
        let view = View {
            read_marks: Arc::new(read_marks::load(&run, &roster)),
            roster: Arc::new(roster),
            local_lists: local.publication().map(Arc::new),
            local: Arc::new(local),
            left: Arc::default(),
            queue_waiting: None,
            reach: Arc::new(Reach::load(&run)),
            lists,
            models,
            earlier_accounts: BTreeMap::new(),
            notice_copies,
            local_archives: None,
            rental_plans: None,
            plan_hint: None,
            plan_hints: BTreeMap::new(),
            archive_copies,
            activities,
            announced: Arc::new(announced),
            notices: Arc::new(notices::load(&run)),
            bell_marks: Arc::new(bell_marks),
            live_requests: None,
            awaiting_live_requests: false,
            move_notices: Arc::new(crate::moves::Notices::load(&run)),
            move_waiting: Arc::default(),
            relay_connected: false,
            bridge: None,
            update: Arc::default(),
            work_calls: false,
            transfers: false,
            agent_moves: false,
            submission_recovery: false,
            conversation_search: false,
            search_copies: BTreeMap::new(),
            served: Arc::default(),
            endpoint,
            system: system_name(),
            versions: LocalVersions::default(),
            legacy_macs: Arc::default(),
            reaching: Arc::default(),
        };
        Self {
            run,
            told_by: None,
            move_files: None,
            view,
            agents_told,
            heard_kept: HeardKept::default(),
            copy_changes,
            announced_kept,
            list_parts: BTreeMap::new(),
            list_journals,
            notice_parts: BTreeMap::new(),
            bell_parts: BTreeMap::new(),
            bell_revisions: BTreeMap::new(),
            archive_parts: BTreeMap::new(),
            activity_parts: BTreeMap::new(),
            model_parts: BTreeMap::new(),
            models_asked: BTreeMap::new(),
            copies_asked: BTreeMap::new(),
            move_parts: crate::moves::transfer::Receiving::default(),
        }
    }

    async fn run(
        mut self,
        mut relay: Option<Relay>,
        mut devices: Option<Devices>,
        publication: PublishedViews,
        mut changes: mpsc::Receiver<Change>,
        mut waiting_updates: watch::Receiver<Arc<BTreeSet<String>>>,
        clock: Clock,
        wait_for_routes: bool,
    ) {
        let PublishedViews {
            heartbeat: revisions,
            views: publish,
            sent_agents,
        } = publication;
        let mut paired = relay_routes::Routes::default();
        let mut dispatch = None;
        let mut move_files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        move_files.set_targets(Vec::new(), vec![(self.run.join("moves"), false)]);
        if let Err(error) = self.refresh_move_ownership().await {
            eprintln!("Refreshing move ownership: {error}");
        }
        let mut heartbeat = timer_fires::interval(Timer::PeerCopyHeartbeat, COPY_HEARTBEAT);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut publisher = relay
            .as_ref()
            .map(|relay| Publisher::start(relay.sender.clone(), self.run.clone(), sent_agents, clock.clone(), wait_for_routes, revisions));
        let mut grants = devices.as_ref().map_or_else(HashMap::new, Devices::grants);
        let mut legacy = devices.as_ref().map(Devices::legacy_watch);
        if let Some(legacy) = &legacy {
            self.view.legacy_macs = Arc::new(legacy.borrow().macs.clone());
        }
        let mut pending_trust = None;
        let mut setup_rosters = None;
        let mut notice_asks = None;
        // (Set while ending moves' notices couldn't be saved: when to try again.)
        let mut expiry_retry: Option<tokio::time::Instant> = None;
        loop {
            let mut beat = false;
            self.view.forget_left(clock());
            let expiry = self
                .view
                .move_notices
                .next_expiry()
                .map(|at| Duration::from_millis(at.saturating_sub(clock()).max(0) as u64))
                .map(|delay| match expiry_retry {
                    Some(retry) => delay.max(retry.saturating_duration_since(tokio::time::Instant::now())),
                    None => delay,
                });
            tokio::select! {
                Ok(()) = waiting_updates.changed() => {
                    self.view.move_waiting = waiting_updates.borrow_and_update().clone();
                    if let Some(publisher) = &mut publisher {
                        publisher.request(self.view.clone(), clock(), Refresh::Moves);
                    }
                }
                change = changes.recv() => match change {
                    Some(Change::Update(update)) => {
                        let announce = !self.view.update.facts.same_news(&update.facts)
                            || self.view.update.bridge != update.bridge;
                        self.view.update = update;
                        if announce && let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::None);
                        }
                    }
                    Some(Change::Versions(versions, done)) => {
                        if self.view.versions != versions {
                            self.view.versions = versions;
                            if let Some(publisher) = &mut publisher {
                                publisher.request(self.view.clone(), clock(), Refresh::None);
                            }
                            hand_over(&publish, &self.view);
                        }
                        let _ = done.send(());
                        continue;
                    }
                    Some(Change::Local(mut local, done)) => {
                        let incoming = Arc::make_mut(&mut local);
                        incoming.ownership.frozen.clone_from(&self.view.local.ownership.frozen);
                        incoming.ownership.journal.clone_from(&self.view.local.ownership.journal);
                        // (Only its rows changed since are made again, #5346.)
                        let before = self.view.local_lists.as_deref().map(|lists| (self.view.local.as_ref(), lists));
                        self.view.local_lists = local.publication_after(before).map(Arc::new);
                        let before = std::mem::replace(&mut self.view.local, local);
                        // (Where its move is told of only as its files are read again.)
                        if before.a_moved_one_left(&self.view.local) && let Err(error) = self.refresh_move_ownership().await {
                            eprintln!("Refreshing move ownership: {error}");
                        }
                        self.view.note_left(&before, clock());
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::None);
                        }
                        // (Readers have it before the sender hears it's taken: what's read from
                        // the view next, this computer's bots' states among it, is read from it.)
                        hand_over(&publish, &self.view);
                        let _ = done.send(());
                        continue;
                    }
                    Some(Change::QueueWaiting(waiting)) => {
                        if self.view.queue_waiting.as_ref() == Some(&waiting) { continue; }
                        self.view.queue_waiting = Some(waiting);
                    }
                    Some(Change::Bell(action, done)) => {
                        let marks = self.view.marked(action, clock());
                        let result = keep_bell(&self.run, &mut self.view.bell_marks, marks);
                        if matches!(result, Ok(true)) {
                            if let Some(publisher) = &mut publisher {
                                publisher.request(self.view.clone(), clock(), Refresh::None);
                            }
                            hand_over(&publish, &self.view);
                        }
                        let _ = done.send(result.map(|_| ()));
                        continue;
                    }
                    Some(Change::FollowAsks(mut asks, done)) => {
                        self.view.live_requests = Some(Arc::new(notices::LiveRequests::of(&mut asks)));
                        self.view.awaiting_live_requests = false;
                        notice_asks = Some(asks);
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::None);
                        }
                        hand_over(&publish, &self.view);
                        let _ = done.send(());
                        continue;
                    }
                    Some(Change::RefreshNotices) => {
                        self.view.notices = Arc::new(notices::load(&self.run));
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::None);
                        }
                    },
                    Some(Change::RefreshAfterWake) => {
                        if let Some(publisher) = &mut publisher { publisher.request(self.view.clone(), clock(), Refresh::All); }
                    },
                    Some(Change::Archives(archives)) => {
                        if self.view.local_archives.as_deref() != Some(&archives) {
                            self.view.local_archives = Some(archives);
                            if let Some(publisher) = &mut publisher {
                                publisher.request(self.view.clone(), clock(), Refresh::None);
                            }
                        }
                    },
                    Some(Change::ReadMarks(key, edit, done)) => {
                        let result = self.edit_marks(key, edit, clock()).await;
                        if !self.view.unchanged_since(&publish.borrow()) { hand_over(&publish, &self.view); }
                        let _ = done.send(result);
                        continue;
                    }
                    Some(Change::PlanHint(hint)) => {
                        if self.view.plan_hint != hint {
                            self.view.plan_hint = hint;
                            if let Some(publisher) = &mut publisher {
                                publisher.request(self.view.clone(), clock(), Refresh::None);
                            }
                        }
                    },
                    Some(Change::RentalPlans(plans)) => {
                        if self.view.rental_plans.as_deref() != Some(&plans) {
                            self.view.rental_plans = Some(plans);
                            if let Some(publisher) = &mut publisher {
                                publisher.request(self.view.clone(), clock(), Refresh::None);
                            }
                        }
                    },
                    Some(Change::Dispatch(dispatcher)) => {
                        let first = dispatch.is_none();
                        dispatch = Some(dispatcher);
                        if first && let Some(publisher) = &mut publisher {
                            publisher.release();
                        }
                    }
                    Some(Change::ReachAgain(key, done)) => {
                        if !self.view.relay_connected || self.view.roster.member(&key).is_none() {
                            let _ = done.send(false);
                            continue;
                        }
                        // It tells that peer its agents now and asks for theirs: an answer marks
                        // it back at once, and none leaves it away once the try is over.
                        let now = clock();
                        let reaching = Arc::make_mut(&mut self.view.reaching);
                        reaching.retain(|_, at| now.saturating_sub(*at) < crate::manage::TRY_FOR);
                        reaching.insert(key, now);
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), now, Refresh::Reach { key });
                        }
                        hand_over(&publish, &self.view);
                        let _ = done.send(true);
                        continue;
                    }
                    Some(Change::WorkCalls) => {
                        self.view.work_calls = true;
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::All);
                        }
                    },
                    Some(Change::TransferWorker) => {
                        self.view.transfers = true;
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::All);
                        }
                    },
                    Some(Change::AgentMoves) => {
                        self.view.agent_moves = true;
                        if let Some(publisher) = &mut publisher { publisher.request(self.view.clone(), clock(), Refresh::All); }
                    }
                    Some(Change::SubmissionRecovery) => {
                        self.view.submission_recovery = true;
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::All);
                        }
                    }
                    Some(Change::SearchCopies(copies)) => {
                        if self.view.search_copies != copies {
                            self.view.search_copies = copies;
                            if let Some(publisher) = &mut publisher {
                                publisher.request(self.view.clone(), clock(), Refresh::None);
                            }
                            hand_over(&publish, &self.view);
                        }
                    }
                    Some(Change::ConversationSearch) => {
                        self.view.conversation_search = true;
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::All);
                        }
                    }
                    Some(Change::SetupRosters(mut rosters)) => {
                        if let Some(roster) = rosters.borrow_and_update().clone() {
                            self.view.roster = roster;
                        }
                        setup_rosters = Some(rosters);
                    },
                    None => return,
                },
                requests = notice_asks_changed(&mut notice_asks) => {
                    if let Some(requests) = requests {
                        if self.view.live_requests.as_deref() != Some(&requests) {
                            self.view.live_requests = Some(Arc::new(requests));
                            if let Some(publisher) = &mut publisher {
                                publisher.request(self.view.clone(), clock(), Refresh::None);
                            }
                        }
                    }
                }
                roster = setup_roster_changed(&mut setup_rosters) => {
                    if let Some(roster) = roster {
                        self.view.roster = roster;
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::All);
                        }
                    }
                }
                () = legacy_changed(&mut legacy) => {
                    // COMPAT(2027-03-11): A released Mac's list changed, or one was let go here.
                    // Goes once no supported upgrade, repair or rollback can reach this older installation.
                    if let Some(legacy) = legacy.as_ref().map(|legacy| legacy.borrow().clone()) {
                        self.view.legacy_macs = Arc::new(legacy.macs.clone());
                        Arc::make_mut(&mut self.view.roster).members = legacy.members.clone();
                        if let Some(relay) = &relay {
                            let hosts = self.view.roster.members.iter().filter_map(|member| member.host()).collect();
                            let _ = relay.sender.trust_legacy(grants.clone(), hosts, legacy.macs.clone()).await;
                        }
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::All);
                        }
                    }
                }
                () = grants_changed(&mut devices) => {
                    if let (Some(relay), Some(devices)) = (&relay, &devices) {
                        let next = devices.grants();
                        if grants.iter().any(|(key, pairing)| next.get(key) != Some(pairing)) {
                            // Let a device that removed itself receive its reply. Route admission
                            // already checks the newer device view while the transport drains.
                            pending_trust = Some(tokio::time::Instant::now() + Duration::from_millis(200));
                        } else if pending_trust.is_none() {
                            let members = self.view.roster.members.iter().filter_map(|member| member.host()).collect();
                            let _ = relay.sender.trust(next.clone(), members).await;
                        }
                        grants = next;
                    }
                }
                () = wait_for_trust(pending_trust) => {
                    pending_trust = None;
                    if let Some(relay) = &relay {
                        let members = self.view.roster.members.iter().filter_map(|member| member.host()).collect();
                        let _ = relay.sender.trust(grants.clone(), members).await;
                    }
                }
                () = paired.reap() => continue,
                event = relay_event(&mut relay) => match event {
                    Some(relay::Event::Connected(address)) => {
                        Arc::make_mut(&mut self.view.reach).reconnected();
                        if let Some(endpoint) = &mut self.view.endpoint
                            && endpoint.address != address
                        {
                            Arc::make_mut(endpoint).address = address;
                        }
                        self.view.relay_connected = true;
                        self.copies_asked.clear();
                        if let Some(publisher) = &mut publisher {
                            publisher.request(self.view.clone(), clock(), Refresh::All);
                        }
                    }
                    Some(event @ (relay::Event::Mail { .. } | relay::Event::Unreachable(_) | relay::Event::Gone { replaced: false, .. })) => {
                        let now = clock();
                        if let (relay::Event::Mail { key, envelope, .. }, Some(devices), Some(relay)) = (&event, &devices, &relay) {
                            match devices.legacy_mail(*key, &envelope.0, now).await {
                                Ok(Some(_)) => {
                                    let legacy = devices.legacy_roster();
                                    self.view.legacy_macs = Arc::new(legacy.macs.clone());
                                    Arc::make_mut(&mut self.view.roster).members = legacy.members.clone();
                                    let hosts = self.view.roster.members.iter().filter_map(|member| member.host()).collect();
                                    let _ = relay.sender.trust_legacy(grants.clone(), hosts, legacy.macs.clone()).await;
                                    if let Some(publisher) = &mut publisher {
                                        publisher.request(self.view.clone(), now, Refresh::All);
                                    }
                                }
                                Ok(None) => {}
                                Err(error) => eprintln!("Keeping released Mac roster: {error}"),
                            }
                        }
                        match tokio::task::spawn_blocking(move || {
                            let result = self.receive(event, now);
                            (self, result)
                        }).await {
                            Ok((resident, result)) => {
                                self = resident;
                                match result {
                                    Ok(received) => {
                                        if let (Some((key, at)), Some(publisher)) = (received.list_ack, &mut publisher) {
                                            if at >= 0 {
                                                publisher.acknowledge(key, at);
                                                if received.refresh.is_none() {
                                                    publisher.request(self.view.clone(), now, if at == 0 { Refresh::None } else { Refresh::Ack });
                                                }
                                            }
                                        }
                                        if let (Some((key, has)), Some(publisher)) = (received.list_has, &mut publisher) {
                                            publisher.compared(key, has);
                                            if received.refresh.is_none() {
                                                publisher.request(self.view.clone(), now, Refresh::Ack);
                                            }
                                        }
                                        if let (Some((host, reply)), Some(relay)) = (received.list_reply, &relay) {
                                            let _ = relay.sender.mail(host, reply).await;
                                        }
                                        if let Some(publisher) = &mut publisher {
                                            if let Some(key) = received.refresh {
                                                publisher.request(self.view.clone(), now, Refresh::Peer { key, ask: received.ask, full_directory: received.full_directory, missing: received.missing });
                                            } else if received.bot_names_changed || received.bell_changed {
                                                publisher.request(self.view.clone(), now, Refresh::None);
                                            }
                                        }
                                        if let (Some((host, reply)), Some(relay)) = (received.reply, &relay) {
                                            let _ = relay.sender.mail(host, reply).await;
                                        }
                                    },
                                    Err(error) => eprintln!("Keeping peer state: {error}"),
                                }
                            }
                            Err(error) => { eprintln!("Keeping peer state: {error}"); return; }
                        }
                    }
                    Some(relay::Event::Session(event)) => {
                        if let Some(relay) = &relay {
                            paired.event(event, &relay.sender, dispatch.as_ref(), devices.as_ref());
                        }
                        continue;
                    }
                    Some(relay::Event::Disconnected(_)) => {
                        self.view.relay_connected = false;
                        if let Some(publisher) = &mut publisher { publisher.request(self.view.clone(), clock(), Refresh::None); }
                    },
                    Some(_) => continue,
                    None => {
                        self.view.relay_connected = false;
                        relay = None;
                        publisher = None;
                    }
                },
                _ = move_files.changed() => {
                    if let Err(error) = self.refresh_move_ownership().await {
                        eprintln!("Refreshing move ownership: {error}");
                    }
                    if let Some(publisher) = &mut publisher { publisher.request(self.view.clone(), clock(), Refresh::Moves); }
                },
                _ = async { match expiry { Some(delay) => timer_fires::sleep(Timer::PeerMoveExpiry, delay).await, None => std::future::pending().await } } => {
                    expiry_retry = None;
                    if let Err(error) = Arc::make_mut(&mut self.view.move_notices).expire(&self.run, clock()) {
                        eprintln!("Keeping moves on other computers: {error}");
                        // A disk that can't be written tells nothing when it can be again: try in a
                        // second, while the rest of the lists go on (#5193).
                        expiry_retry = Some(tokio::time::Instant::now() + EXPIRY_RETRY);
                    }
                },
                _ = heartbeat.tick(), if self.view.relay_connected && !self.view.roster.members.is_empty() => {
                    // Existing peers age out their copies; retain the wire heartbeat, never a
                    // three-second scan. Local changes and move files publish immediately.
                    if let Some(publisher) = &mut publisher { publisher.request(self.view.clone(), clock(), Refresh::Heartbeat); }
                    beat = true;
                },
            }
            // Only a changed accepted membership retires copies. Going offline never does.
            let removed = {
                let before = publish.borrow();
                !Arc::ptr_eq(&before.roster, &self.view.roster)
                    && before.roster.members.iter().any(|old| self.view.roster.member(&old.key).is_none())
            };
            if removed {
                let roster = self.view.roster.clone();
                let member = |key: &ComputerKey| roster.member(key).is_some();
                self.view.lists.retain(|key, _| member(key));
                Arc::make_mut(&mut self.view.read_marks).retain(|id, _|
                    kuvo_wire::keys::decode_exact::<32>(id).is_some_and(|key| member(&key)));
                self.view.plan_hints.retain(|key, _| member(key));
                self.view.models.retain(|key, _| member(key));
                self.view.earlier_accounts.retain(|key, _| member(key));
                self.view.notice_copies.retain(|key, _| member(key));
                self.view.archive_copies.retain(|key, _| member(key));
                self.view.activities.retain(|key, _| member(key));
                self.agents_told.retain(|key, _| member(key));
                self.list_parts.retain(|key, _| member(key));
                self.notice_parts.retain(|key, _| member(key));
                self.bell_parts.retain(|key, _| member(key));
                self.bell_revisions.retain(|key, _| member(key));
                self.archive_parts.retain(|key, _| member(key));
                self.activity_parts.retain(|key, _| member(key));
                self.model_parts.retain(|key, _| member(key));
                self.models_asked.retain(|key, _| member(key));
                let run = self.run.clone();
                let _ = tokio::task::spawn_blocking(move || prune_copies(&run, &roster)).await;
            }
            // Only a changed view is told to those who follow it: every mail from another computer
            // woke them all to work out what they show again (#5165, #5276). One that judges the
            // others by the clock wakes for that itself (`View::next_shown_change`); the minute's
            // beat is still told, as the clock for what changes slowly (a notice's age, an away
            // computer's agents, a move's two days).
            if beat || !self.view.unchanged_since(&publish.borrow()) {
                timer_fires::fired(Timer::PeersViewTold);
                publish.send_replace(Arc::new(self.view.clone()));
            }
        }
    }

    /// A move can activate after OpenCode already published the imported row.
    /// Use the durable ownership change to publish it even if that row stays the same.
    async fn refresh_move_ownership(&mut self) -> io::Result<()> {
        let run = self.run.clone();
        let last = self.move_files.clone();
        let refreshed = tokio::task::spawn_blocking(move || {
            let stamp = file_stamp(&run.join("moves"))?;
            if stamp == last {
                return Ok(None);
            }
            let mut ownership = Ownership::default();
            crate::moves::locate_checked(&run, &mut ownership)?;
            Ok::<_, io::Error>(Some((stamp, ownership)))
        })
        .await??;
        if let Some((stamp, ownership)) = refreshed {
            self.move_files = stamp;
            let local = Arc::make_mut(&mut self.view.local);
            local.ownership.frozen = ownership.frozen;
            local.ownership.journal = ownership.journal;
            self.view.local_lists = local.publication().map(Arc::new);
        }
        Ok(())
    }

    fn receive(&mut self, event: relay::Event, now: Millis) -> io::Result<Received> {
        match event {
            relay::Event::Unreachable(address)
            | relay::Event::Gone {
                address,
                replaced: false,
            } => {
                if let Some(peer) = self.view.roster.at_address(address) {
                    let key = encode(&peer.key);
                    self.view.plan_hints.remove(&peer.key);
                    self.copies_asked.retain(|(asked, _), _| *asked != peer.key);
                    change_reach(&mut self.view.reach, |reach| {
                        if matches!(event, relay::Event::Gone { .. }) {
                            reach.left(key.clone());
                        }
                        reach.unreachable(&self.run, &key, now)
                    })?;
                }
            }
            relay::Event::Mail {
                key,
                envelope: Envelope(mut payload),
                ..
            } => {
                let Some(peer) = self.view.roster.member(&key) else {
                    return Ok(Received::default());
                };
                // Only an equality hint. A changed one costs a read from the holder,
                // and cannot grant authority or replace a row on its own.
                if let Some(hint) = payload.get("planHint").and_then(Value::as_str) {
                    if hint.is_empty() {
                        self.view.plan_hints.remove(&key);
                    } else if hint.len() <= 16 {
                        self.view.plan_hints.insert(key, hint.to_owned());
                    }
                }
                // Temporary queue reads deliberately leave durable reach alone.
                if payload
                    .get("workQueue")
                    .and_then(|value| value.get("memory"))
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    return Ok(Received::default());
                }
                let id = encode(&key);
                let needs_heard_stamp = self.view.announced.get(&id).is_some_and(|entry| {
                    entry.heard.is_none_or(|heard| {
                        now.saturating_sub(heard) >= HEARD_EVERY
                            || self
                                .view
                                .reaching
                                .get(&key)
                                .is_some_and(|asked| heard < *asked)
                    })
                });
                // An authenticated conversation reply is mail from its computer too.
                // Stream chunks and heartbeats can be frequent: only revisit durable
                // reach when the peer was away or its last-heard stamp needs renewing.
                if payload
                    .get("sessionFollow")
                    .and_then(|value| value.get("part"))
                    .is_some_and(Value::is_object)
                    && self.view.reach.away_since(&id).is_none()
                    && self.view.reach.last_found_away(&id).is_none()
                    && !needs_heard_stamp
                {
                    return Ok(Received::default());
                }
                // (Back from a switch to a new release: how long it took says when the next is.)
                if self.view.announced.get(&id).and_then(Announcement::release).is_some() {
                    let seen = self.view.lists.get(&key).map(|copy| copy.seen);
                    keep_field("release reach", change_reach(&mut self.view.reach, |reach| reach.switched(&self.run, &id, seen, now)));
                }
                let back = keep_field("reach", change_reach(&mut self.view.reach, |reach| reach.heard(&self.run, &id))).unwrap_or(false);
                let before = self.view.announced.get(&id);
                let was_quiet = before
                    .and_then(|entry| entry.heard)
                    .is_some_and(|heard| self.view.reach.peer_is_away(&id, Some(heard), now));
                let agents_at = payload.get("agentsAt").and_then(Value::as_i64);
                let confirmed = agents_at.is_some_and(|at| before.is_some_and(|entry| entry.at == at));
                // What changed since the announcement it last sent, which one that missed it can't
                // take: that one asks for it whole.
                let mut missed_agents = agents_at.is_some() && !confirmed;
                if let Some(change) = payload.remove("agentsDelta") {
                    match self.agents_told.get(&key).and_then(|told| told.changed(&id, change)) {
                        Some(whole) => { payload.insert("agents".into(), whole); }
                        None => missed_agents = true,
                    }
                }
                let announced = payload.remove("agents").and_then(|value| {
                    let (at, bytes) = word::split(&value);
                    let entry = self.view.incoming_announcement(peer, value, now)?;
                    let told = self.agents_told.entry(key).or_default();
                    let to = at.map(|at| (id.clone(), at)).into_iter().collect();
                    if let Err(error) = told.say(&copy_path(&self.run, &key, word::FILE), bytes, to) {
                        eprintln!("Keeping what {} told of its agents: {error}", peer.name);
                    }
                    Some(entry)
                });
                if let Some(says) = announced.as_ref().or(before.filter(|_| confirmed))
                    && let Some(relay) = &self.told_by
                {
                    use crate::relay::Reads;
                    let packed = says.supports(kuvo_wire::mail::PACKED).then_some(Reads::Packed);
                    relay.takes_bytes(key, packed.or(says.supports(kuvo_wire::mail::BYTES).then_some(Reads::Bytes)));
                }
                // A fresh bot name may change our at-work rows for its linked conversations.
                // Ignore agent order and ordinary session title changes to keep peer mail quiet.
                fn bot_names(entry: &Announcement) -> BTreeSet<(&str, &str, &str)> {
                    entry.list.iter().filter_map(AnnouncedAgent::work_bot).collect()
                }
                let mut bot_names_changed = announced.as_ref().is_some_and(|entry| {
                    bot_names(entry) != before.map(bot_names).unwrap_or_default()
                });
                if let Some(entry) = announced.or_else(|| {
                    let before = before?;
                    // (The minute's mail confirms it each time, and is kept every few minutes.)
                    let confirms = confirmed && (!payload.contains_key("activity") || !before.confirmed_this_run
                        || before.received_at.is_none_or(|at| now.saturating_sub(at) >= HEARD_EVERY));
                    if !back && !needs_heard_stamp && !confirms {
                        return None;
                    }
                    // The new guest may be sending setup mail before it can
                    // take work. Keep the directory for menus, and wait for
                    // its own announcement or revision check before using it.
                    let returning = (back || was_quiet) && before.supports(crate::manage::RENTAL_GUEST_FEATURE);
                    Some(Announcement {
                        heard: Some(now),
                        confirmed_this_run: confirmed || (!returning && before.confirmed_this_run),
                        received_at: if confirmed { Some(now) } else { before.received_at },
                        ..before.clone()
                    })
                }) {
                    let mut all = (*self.view.announced).clone();
                    all.insert(id.clone(), entry);
                    let kept = self.announced_kept.keep(&self.run, &all, &id, self.view.announced.get(&id), now);
                    if keep_field("announcement", kept).is_some() {
                        self.view.announced = Arc::new(all);
                    } else {
                        bot_names_changed = false;
                    }
                }
                let previous = self.view.lists.get(&key).cloned();
                let before = previous.as_ref().map(|copy| copy.at);
                let accounts = self.view.lists.get(&key).and_then(|copy| copy.value.accounts.clone());
                let received = keep_field("lists", take_copy(
                    key,
                    payload.remove("setupLists"),
                    now,
                    &mut self.list_parts,
                    &mut self.view.lists,
                    |copy| copy.keep(&copy_path(&self.run, &key, LIST_FILE)),
                )).flatten();
                if received.is_some_and(|at| at > 0) && received != before
                    && let (Some(was), Some(now)) = (previous, self.view.lists.get(&key))
                {
                    // A complete replacement after reconnect can include deletions too.
                    let pictures = kuvo_pictures::Copies::at(&copy_path(&self.run, &key, ""));
                    let current: BTreeSet<_> = now.value.sessions.iter().map(|row| &row.id).collect();
                    for old in &was.value.sessions {
                        if !current.contains(&old.id) { pictures.forget(&old.id); }
                    }
                }
                if received.is_some_and(|at| at > 0) && received != before
                    && let Err(error) = self.list_journals.clear(&self.run, key)
                {
                    eprintln!("Removing covered list journal: {error}");
                }
                let supports = self.view.announced.get(&id).is_some_and(|entry| entry.supports(delta::FEATURE));
                let mut list_reply = if supports { received } else { None };
                if let Some(value) = payload.remove("setupListsDelta") {
                    let chained = (value["chain"] == true).then(|| value["at"].as_i64()).flatten();
                    list_reply = keep_field("list change", delta::take(
                        &self.run, key, value, now, &mut self.list_parts, &mut self.view.lists, &mut self.list_journals,
                    )).flatten();
                    if chained.is_some_and(|at| at > 0 && list_reply == Some(at)) {
                        list_reply = None;
                    }
                }
                if self.view.lists.get(&key).is_some_and(|copy| copy.value.accounts.is_some()) {
                    self.view.earlier_accounts.remove(&key);
                } else if let Some(accounts) = accounts {
                    self.view.earlier_accounts.insert(key, accounts);
                }
                // Activity confirms only the exact list revision. A restored
                // receiver can have an older checkpoint or no copy at all.
                if let Some(at) = payload.get("setupListsAt").and_then(Value::as_i64) {
                    if let Some(copy) = self.view.lists.get_mut(&key).filter(|copy| copy.at == at) {
                        Arc::make_mut(copy).seen = now;
                    } else {
                        list_reply = Some(0);
                    }
                }
                let mut list_has = None;
                let compared = payload.remove("setupListsCheck").map(|check| {
                    let kept = self.view.lists.get_mut(&key);
                    let has = delta::compare(&check, kept.as_deref().map(Arc::as_ref));
                    if let (Some(has), Some(kept)) = (&has, kept) && has.same() {
                        Arc::make_mut(kept).seen = now;
                    }
                    match has {
                        Some(has) => envelope(json!({"at":now,"setupListsHas":has})),
                        None => envelope(json!({"at":now,"setupListsAck":0})),
                    }
                });
                if let Some(has) = payload.remove("setupListsHas").and_then(|has| serde_json::from_value(has).ok()) {
                    list_has = Some((key, has));
                }
                let list_ack = payload.remove("setupListsAck").and_then(|value| value.as_i64()).map(|at| (key, at));
                let list_reply = compared.or_else(|| list_reply.map(|at| envelope(json!({"at":now,"setupListsAck":at}))))
                    .and_then(|reply| Some((peer.host()?, reply)));
                let mut missing = Vec::new();
                use copy_changes::Since;
                let notice_since = payload.get("noticeCopy").and_then(|copy| copy.get("delta")).cloned()
                    .map_or(Since::Whole, Since::Change);
                if !expand(payload.get_mut("archiveCopy"), self.view.archive_copies.get(&key)) {
                    missing.push("archiveCopy");
                }
                if !expand(payload.get_mut("noticeCopy"), self.view.notice_copies.get(&key)) {
                    missing.push("noticeCopy");
                }
                let noticed = keep_field("notices", take_copy(
                    key,
                    payload.remove("noticeCopy"),
                    now,
                    &mut self.notice_parts,
                    &mut self.view.notice_copies,
                    |copy| self.copy_changes.keep(&self.run, key, NOTICE_FILE, copy, notice_since),
                )).flatten();
                if noticed.is_some() { self.copies_asked.remove(&(key, "noticeCopy")); }
                let bell_changed = if let Some(given) = decode_told::<notices::MarkPublication>(
                    key, payload.remove("noticeMarks"), &mut self.bell_parts
                ) {
                    self.copies_asked.remove(&(key, "noticeMarks"));
                    if given.value.base.is_some() && given.value.base != self.bell_revisions.get(&key).copied() {
                        missing.push("noticeMarks");
                        false
                    } else {
                        let mut marks = (*self.view.bell_marks).clone();
                        marks.merge(&given.value.marks, now);
                        if let Some(changed) = keep_field("bell marks", keep_bell(&self.run, &mut self.view.bell_marks, marks)) {
                            self.bell_revisions.insert(key, given.at);
                            changed
                        } else {
                            false
                        }
                    }
                } else { false };
                let archived = keep_field("archive", take_copy(
                    key,
                    payload.remove("archiveCopy"),
                    now,
                    &mut self.archive_parts,
                    &mut self.view.archive_copies,
                    |copy| archives::keep(&self.run, key, copy),
                )).flatten();
                if archived.is_some() { self.copies_asked.remove(&(key, "archiveCopy")); }
                if payload.get("noticeMarksAt").and_then(Value::as_i64)
                    .is_some_and(|at| self.bell_revisions.get(&key) != Some(&at)) {
                    missing.push("noticeMarks");
                }
                if let Some(at) = payload.get("noticeAt").and_then(Value::as_i64) {
                    let before = self.view.notice_copies.get(&key).map(|copy| (copy.at, copy.seen));
                    if let (Some(copy), Some((had, seen))) = (self.view.notice_copies.get_mut(&key), before)
                        && confirm_copy(copy, at, now, payload.get("copyDigest"))
                    {
                        self.copies_asked.remove(&(key, "noticeCopy"));
                        if self.heard_kept.due((key, NOTICE_FILE), seen, now) || had != at {
                            keep_field("notice confirmation", self.copy_changes.keep(&self.run, key, NOTICE_FILE, copy, Since::Same));
                        }
                    } else {
                        missing.push("noticeCopy");
                    }
                }
                if let Some(at) = payload.get("archiveAt").and_then(Value::as_i64) {
                    let before = self.view.archive_copies.get(&key).map(|copy| copy.at);
                    if let (Some(copy), Some(had)) = (self.view.archive_copies.get_mut(&key), before)
                        && confirm_copy(copy, at, now, payload.get("copyDigest"))
                    {
                        if had != at {
                            keep_field("archive confirmation", archives::keep(&self.run, key, copy));
                        }
                        self.copies_asked.remove(&(key, "archiveCopy"));
                    } else {
                        missing.push("archiveCopy");
                    }
                }
                let (told, partly) = later::partly(|| decode_told::<lists::ToldModels>(key, payload.remove("models"), &mut self.model_parts));
                if let Some(mut told) = told {
                    self.models_asked.remove(&key);
                    told.value.short = partly.then(|| KNOWS.to_owned());
                    // Only changed catalogs advance their local receipt. A peer's
                    // own clock and confirmations of unrelated lists don't count.
                    told.value.received = self.view.models.get(&key).and_then(|old| old.received);
                    if told.value.received.is_none() || self.view.models.get(&key).is_none_or(|kept| **kept != told.value) {
                        // Preserve delivery order even across a clock correction or
                        // two confirmations in the same millisecond.
                        let latest = self.view.models.values().filter_map(|model| model.received).max();
                        told.value.received = Some(latest.map_or(now, |at| now.max(at.saturating_add(1))));
                        if keep_field("models", kept::write(&copy_path(&self.run, &key, MODELS_FILE), &told.value)).is_some() {
                            self.view.models.insert(key, Arc::new(told.value));
                        }
                    }
                }
                if let Some(named) = payload.get("modelsAre").and_then(Value::as_str)
                    // A 105 copy has no receipt order. Ask until its first
                    // confirmation, retrying a lost answer at the usual interval.
                    && self.view.models.get(&key).is_none_or(|kept| kept.received.is_none() || kept.fingerprint != named || kept.short.as_deref().is_some_and(|by| by != KNOWS))
                    // (Said again while the list is on its way.)
                    && self.models_asked.get(&key).is_none_or(|(asked, at)| asked != named
                        || now.saturating_sub(*at) >= MODELS_ASKED)
                {
                    self.models_asked.insert(key, (named.to_owned(), now));
                    missing.push("models");
                }
                if let Some(at) = payload.get("activity").and_then(|v| v.get("same")).and_then(Value::as_i64) {
                    if let Some(copy) = self.view.activities.get_mut(&key).filter(|copy| copy.at == at) {
                        let heard = std::mem::replace(&mut Arc::make_mut(copy).heard, now);
                        if self.heard_kept.due((key, "activity"), heard, now) {
                            keep_field("activity confirmation", activity::save(&self.run, &key, copy));
                        }
                    } else {
                        missing.push("activity");
                    }
                } else if let Some(value) = payload.remove("activity") {
                    keep_field("activity", activity::take(
                        &self.run,
                        key,
                        now,
                        value,
                        &mut self.view.activities,
                        &mut self.activity_parts,
                    ));
                }
                let moves = if let Some(moving) = payload.remove("moving") {
                    Some(Arc::make_mut(&mut self.view.move_notices).take(&self.run, &self.view.roster, key, moving, now))
                } else {
                    payload.get("movingAt").and_then(Value::as_str)
                        .map(|digest| self.view.move_notices.confirm(&self.run, &key, digest, now))
                };
                if let Some(result) = moves && keep_field("moves", result) != Some(true) {
                    missing.push("moving");
                }
                let full_directory = (payload.get("ask").and_then(Value::as_str) == Some("agentsFull"))
                    .then(|| payload.get("agentsHas").and_then(Value::as_i64).unwrap_or(0));
                let ask = full_directory.is_some() || payload.get("ask").and_then(Value::as_str) == Some("agents");
                missing.retain(|field| {
                    if !["archiveCopy", "noticeCopy", "noticeMarks", "moving"].contains(field) { return true; }
                    let asked = self.copies_asked.entry((key, field));
                    if matches!(&asked, Entry::Occupied(at) if (0..COPY_ASKED).contains(&now.saturating_sub(*at.get()))) { return false; }
                    asked.insert_entry(now);
                    true
                });
                // What it has goes along: the same is confirmed, and an earlier one only changed.
                let has = || {
                    let digest = |bytes: Option<Arc<[u8]>>| bytes.map(|bytes| encode(&Sha256::digest(bytes)));
                    missing.iter().filter_map(|field| Some((*field, match *field {
                        "archiveCopy" => digest(self.view.archive_copies.get(&key)?.bytes()),
                        "noticeCopy" => digest(self.view.notice_copies.get(&key)?.bytes()),
                        _ => None,
                    }?))).collect::<BTreeMap<_, _>>()
                };
                let reply = if missing == ["archiveCopy"] {
                    peer.host().map(|host| (host, envelope(json!({"at":now,"ask":"archive","has":has()}))))
                } else if !missing.is_empty() {
                    peer.host().map(|host| (host, envelope(json!({"at":now,"ask":"copies","missing":missing,"has":has()}))))
                } else if missed_agents {
                    peer.host().map(|host| (host, envelope(json!({
                        "at":now,"ask":"agentsFull","agentsHas":self.view.announced.get(&id).map_or(0, |entry| entry.at)
                    }))))
                } else if !self.view.transfers
                    && let (Some(movement), Some(host)) = (payload.get("move"), peer.host())
                {
                    let reply = if movement["op"].as_str() == Some("part") {
                        self.move_parts.take(&self.run, &id, movement, now)?
                    } else {
                        crate::moves::receipt::replay(&self.run, &id, movement, now)
                            .map_err(io::Error::other)?
                    };
                    reply.map(|reply| (host, reply))
                } else {
                    None
                };
                return Ok(Received {
                    refresh: (back || was_quiet || ask || payload.get("ask").is_some_and(|ask| ask == "archive" || ask == "copies"))
                        .then_some(key),
                    full_directory,
                    missing: match payload.get("ask").and_then(Value::as_str) {
                        Some("archive") => vec!["archiveCopy"],
                        Some("copies") => ["activity", "archiveCopy", "noticeCopy", "noticeMarks", "models", "moving"]
                            .into_iter().filter(|field| payload.get("missing").and_then(Value::as_array)
                                .is_none_or(|fields| fields.iter().any(|name| name == *field))).collect(),
                        _ => Vec::new(),
                    }.into_iter().map(|field| Missing {
                        field,
                        has: payload.get("has").and_then(|has| has.get(field)).and_then(Value::as_str).map(str::to_owned),
                    }).collect(),
                    bot_names_changed,
                    bell_changed,
                    ask,
                    reply,
                    list_reply,
                    list_ack,
                    list_has,
                });
            }
            _ => {}
        }
        Ok(Received::default())
    }
}

fn keep_bell(run: &Path, current: &mut Arc<notices::Marks>, marks: notices::Marks) -> io::Result<bool> {
    if **current == marks {
        return Ok(false);
    }
    marks.save(run)?;
    *current = Arc::new(marks);
    Ok(true)
}

/// A single mail can carry several independent publications. Leave a failed
/// write for inventory repair without losing the others or their replies.
fn keep_field<T>(field: &str, result: io::Result<T>) -> Option<T> {
    result.inspect_err(|error| eprintln!("Keeping peer {field}: {error}")).ok()
}

/// Changes what's known of reaching the others, replacing that part of the view only when it
/// changed: most mail changes nothing there, and a view that's the same is told to no one. (Kept
/// as far as it got when writing it fails part way, as the files are.)
fn change_reach<T>(reach: &mut Arc<Reach>, change: impl FnOnce(&mut Reach) -> io::Result<T>) -> io::Result<T> {
    let mut changing = (**reach).clone();
    let changed = change(&mut changing);
    if changing != **reach {
        *reach = Arc::new(changing);
    }
    changed
}

/// Tells the view at once, for a change its sender waits on (counted apart from the rest: a test
/// tells the two kinds apart).
fn hand_over(publish: &watch::Sender<Arc<View>>, view: &View) {
    timer_fires::fired(Timer::PeersViewHanded);
    publish.send_replace(Arc::new(view.clone()));
}

async fn wait_for_trust(until: Option<tokio::time::Instant>) {
    if let Some(until) = until {
        timer_fires::sleep_until(Timer::PeerTrust, until).await;
    } else {
        std::future::pending::<()>().await;
    }
}

async fn legacy_changed(legacy: &mut Option<watch::Receiver<Arc<LegacyRoster>>>) {
    if let Some(legacy) = legacy
        && legacy.changed().await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

async fn grants_changed(devices: &mut Option<Devices>) {
    if let Some(device) = devices
        && device.changed().await.is_ok()
    {
        return;
    }
    std::future::pending().await
}

async fn notice_asks_changed(asks: &mut Option<kuvo_agents::session_runs::NoticeRequests>) -> Option<notices::LiveRequests> {
    let Some(receiver) = asks.as_mut() else {
        return std::future::pending().await;
    };
    if receiver.changed().await.is_err() {
        *asks = None;
        // The resident that owned those requests has gone.
        return Some(notices::LiveRequests::default());
    }
    Some(notices::LiveRequests::of(receiver))
}

async fn setup_roster_changed(
    rosters: &mut Option<watch::Receiver<Option<Arc<Roster>>>>,
) -> Option<Arc<Roster>> {
    let Some(receiver) = rosters.as_mut() else {
        return std::future::pending().await;
    };
    if receiver.changed().await.is_err() {
        *rosters = None;
        return None;
    }
    receiver.borrow_and_update().clone()
}

async fn relay_event(relay: &mut Option<Relay>) -> Option<relay::Event> {
    if let Some(relay) = relay {
        relay.events.recv().await
    } else {
        std::future::pending().await
    }
}

/// The only entries we own here are cache directories named by canonical computer keys.
fn prune_copies(run: &Path, roster: &Roster) {
    let root = run.join("peers");
    if !root.symlink_metadata().is_ok_and(|entry| entry.is_dir()) { return; }
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(key) = kuvo_wire::keys::decode_exact::<32>(name) else { continue };
        if encode(&key) != name || roster.member(&key).is_some() || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if let Err(error) = kuvo_store::files::remove_tree_synced(&entry.path()) {
            eprintln!("Removing old peer copies: {error}");
        }
    }
}

pub(crate) fn copy_path(run: &Path, key: &ComputerKey, file: &str) -> PathBuf {
    run.join("peers").join(encode(key)).join(file)
}

/// What your other computers last told of their agents, as it's kept (`run/peer-agents.json` and
/// what changed since).
pub fn kept_announcements(run: &Path) -> Announcements {
    announced::read(run).0
}

fn read_copies<T: Said>(
    run: &Path,
    roster: &Roster,
    file: &str,
) -> BTreeMap<ComputerKey, Arc<Copy<T>>> {
    roster
        .members
        .iter()
        .filter_map(|peer| {
            Some((
                peer.key,
                Arc::new(Copy::load(&copy_path(run, &peer.key, file))?),
            ))
        })
        .collect()
}

#[derive(Deserialize)]
struct Told<T> {
    at: Millis,
    #[serde(flatten)]
    value: T,
}

fn decode_told<T: DeserializeOwned>(
    key: ComputerKey,
    value: Option<Value>,
    pending: &mut BTreeMap<ComputerKey, Parts>,
) -> Option<Told<T>> {
    serde_json::from_value(whole(key, value?, pending)?).ok()
}

/// What was told, once all its parts are here.
fn whole(key: ComputerKey, value: Value, pending: &mut BTreeMap<ComputerKey, Parts>) -> Option<Value> {
    let Some(part) = value.get("part") else { return Some(value) };
    let part = Part::deserialize(part).ok()?;
    serde_json::from_slice(&pending.entry(key).or_default().add(part)?).ok()
}

fn confirm_copy<T: Clone + Said>(copy: &mut Arc<Copy<T>>, at: Millis, now: Millis, digest: Option<&Value>) -> bool {
    if let Some(hash) = digest {
        let Some(bytes) = copy.bytes() else { return false };
        if hash != &encode(&Sha256::digest(bytes)) || at < copy.at { return false; }
    } else if copy.at != at {
        return false;
    }
    let copy = Arc::make_mut(copy);
    copy.at = at;
    copy.seen = now;
    true
}

/// A delta fits one mail. A missing or different base asks for
/// this stream alone, leaving the last complete publication untouched.
fn expand<T: Said>(value: Option<&mut Value>, base: Option<&Arc<Copy<T>>>) -> bool {
    let Some(value) = value else { return true };
    let Some(delta) = value.get_mut("delta").map(Value::take) else { return true };
    if base.is_some_and(|copy| Some(copy.at) >= value["at"].as_i64()) {
        *value = Value::Null;
        return true;
    }
    let whole = base.and_then(|copy| copy.bytes())
        .and_then(|bytes| crate::copy_delta::apply(&bytes, delta))
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    if let Some(Value::Object(mut doc)) = whole {
        doc.insert("at".into(), value["at"].take());
        *value = Value::Object(doc);
        true
    } else {
        *value = Value::Null;
        false
    }
}

fn take_copy<T: Said>(
    key: ComputerKey,
    value: Option<Value>,
    seen: Millis,
    pending: &mut BTreeMap<ComputerKey, Parts>,
    copies: &mut BTreeMap<ComputerKey, Arc<Copy<T>>>,
    keep: impl FnOnce(&Copy<T>) -> io::Result<()>,
) -> io::Result<Option<Millis>> {
    let Some(Value::Object(mut said)) = value.and_then(|value| whole(key, value, pending)) else {
        return Ok(None);
    };
    let at = said.get("at").and_then(Value::as_i64);
    said.retain(|name, _| name != "at");
    let Some(copy) = at.and_then(|at| Copy::<T>::read(at, seen, &Value::Object(said))) else {
        return Ok(None);
    };
    if let Some(before) = copies.get(&key).filter(|before| before.at >= copy.at) {
        // Wall-clock revisions can repeat after a sender restart. Never confirm
        // a different baseline for future deltas. Keep the old journal until
        // the sender supplies a complete copy at a fresh revision.
        if before.at == copy.at && (before.value != copy.value || before.said != copy.said) {
            return Ok(Some(0));
        }
        return Ok(Some(before.at));
    }
    keep(&copy)?;
    let at = copy.at;
    copies.insert(key, Arc::new(copy));
    Ok(Some(at))
}

/// An explicitly advanced directory publication for testing consumers of its watch stream.
#[cfg(test)]
pub(crate) fn controlled_reader(run: PathBuf, roster: Roster, bridge: BridgeAdmission, clock: Millis) -> (Reader, watch::Sender<Arc<View>>) {
    let mut view = Resident::load(run.clone(), roster, None).view;
    view.bridge = Some(Arc::new(bridge));
    let (publish, views) = watch::channel(Arc::new(view));
    let (_, agent_mail) = watch::channel(AgentMail::new());
    (Reader { heartbeat: Arc::default(), views, agent_mail, clock: Arc::new(move || clock), run: Arc::new(run), wakes: Wakes::default() }, publish)
}

#[cfg(test)]
mod refresh_batch_tests {
    use super::*;

    #[test]
    fn only_what_work_or_a_letter_waits_for_is_told_before_the_minutes_mail() {
        let names = |all: &[&str]| all.iter().map(|name| name.to_string()).collect::<BTreeSet<_>>();
        let told = SentAgents { sessions: Arc::new(names(&["ses_a", "ses_b"])), complete: true, work_ready: false };
        assert!(told.lacks(&names(&["ses_a", "ses_b", "ses_new"]), true, false));
        assert!(told.lacks(&names(&["ses_a", "ses_b"]), true, true), "the update it tried out is confirmed");
        assert!(!told.lacks(&names(&["ses_a"]), true, false), "a conversation gone");
        assert!(!told.lacks(&names(&["ses_a", "ses_b"]), true, false));
    }

    #[test]
    fn busy_publication_coalesces_changes_without_losing_explicit_refreshes() {
        let mut batch = RefreshBatch::default();
        let asking = [1; 32];
        let reaching = [2; 32];
        let other = [3; 32];
        batch.merge(Refresh::Peer { key: asking, ask: true, full_directory: None, missing: vec![] });
        batch.merge(Refresh::Reach { key: reaching });
        for _ in 0..100 {
            batch.merge(Refresh::None);
            batch.merge(Refresh::Peer { key: asking, ask: false, full_directory: None, missing: vec![] });
        }
        batch.merge(Refresh::Moves);
        assert!(batch.forced(&asking));
        assert!(batch.forced(&reaching));
        assert!(!batch.forced(&other));
        assert!(batch.repeat_moves());
        assert!(batch.moves && batch.plain && !batch.all);
        assert_eq!(batch.peers.len(), 1);
        batch.merge(Refresh::All);
        assert!(batch.forced(&other));
    }
}

#[cfg(test)]
mod announced_tests {
    use super::*;

    #[test]
    fn a_members_version_is_the_kuvo_that_runs_not_its_apps_version() {
        let run = tempfile::tempdir().unwrap();
        let roster = Roster {
            here: Some([1; 32]),
            main: Some([1; 32]),
            name: "Here".into(),
            members: vec![crate::directory::Member {
                id: None,
                key: [7; 32],
                address: Some([8; 16]),
                name: "Other".into(),
                kind: crate::session::ComputerKind::Machine,
            }],
        };
        let mut view = Resident::load(run.path().to_owned(), roster, None).view;
        let peer = view.roster.members[0].clone();
        let told = view
            .incoming_announcement(
                &peer,
                json!({"at": 1_000, "list": [], "computer": {"kuvo": "0.8.0-beta.66", "version": "0.7.9"}}),
                1_000,
            )
            .expect("a newer announcement");
        Arc::make_mut(&mut view.announced).insert(encode(&peer.key), told);
        assert_eq!(view.member_versions(), vec![(peer.key, Some("0.8.0-beta.66"))]);

        // A computer from before it said `kuvo` runs the version it names.
        let told = view
            .incoming_announcement(
                &peer,
                json!({"at": 2_000, "list": [], "computer": {"version": "0.8.0-beta.65"}}),
                2_000,
            )
            .expect("a newer announcement");
        Arc::make_mut(&mut view.announced).insert(encode(&peer.key), told);
        assert_eq!(view.member_versions(), vec![(peer.key, Some("0.8.0-beta.65"))]);
    }

    #[test]
    fn one_computer_this_box_cant_read_leaves_the_others_bots() {
        let run = tempfile::tempdir().unwrap();
        let bot = json!({"session": "ses_one", "name": "Helper", "kind": "bot", "id": "bot_one"});
        std::fs::write(run.path().join("peer-agents.json"), json!({
            "kept": {"at": 5, "kind": "machine", "list": [bot]},
            "unreadable": {"at": "yesterday", "list": {}},
        }).to_string()).unwrap();
        let roster = Roster { here: None, name: "Here".into(), main: None, members: vec![] };
        let told = Resident::load(run.path().to_owned(), roster, None).view.announced;
        assert_eq!(told.keys().collect::<Vec<_>>(), ["kept"]);
        assert_eq!(told["kept"].list[0].id.as_deref(), Some("bot_one"));
    }

    /// The view is told again to those who follow it only when a part of it changed: an equal
    /// copy is the same view, and any part replaced (even with an equal value) is a change.
    /// Every mail from another computer woke them all (#5165).
    #[test]
    fn a_view_is_unchanged_until_a_part_of_it_is_replaced() {
        let run = tempfile::tempdir().unwrap();
        let roster = Roster { here: None, name: "Here".into(), main: None, members: vec![] };
        let published = Resident::load(run.path().to_owned(), roster, None).view;
        let mut view = published.clone();
        assert!(view.unchanged_since(&published));
        Arc::make_mut(&mut view.reach);
        assert!(!view.unchanged_since(&published), "a part replaced");
        let mut view = published.clone();
        view.relay_connected = !view.relay_connected;
        assert!(!view.unchanged_since(&published), "a flag turned");
        let mut view = published.clone();
        Arc::make_mut(&mut view.move_waiting).insert("ses_moving".into());
        assert!(!view.unchanged_since(&published), "a conversation waiting to move");
    }

    #[test]
    fn move_features_distinguish_starting_workers_from_missing_ones() {
        let run = tempfile::tempdir().unwrap();
        let mut view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        view.served = ["moves", "moves.check", "moves.two-computers", "moves.agents"].into();
        let starting = view.features();
        assert!(starting.contains(&crate::moves::STARTING));
        assert!(starting.contains(&crate::moves::AGENTS_STARTING));
        assert!(!starting.contains(&"moves"));
        assert!(!starting.contains(&"moves.agents"));
        view.transfers = true;
        let transfers = view.features();
        assert!(transfers.contains(&"moves"));
        assert!(!transfers.contains(&crate::moves::STARTING));
        assert!(transfers.contains(&crate::moves::AGENTS_STARTING));
        view.agent_moves = true;
        let ready = view.features();
        assert!(ready.contains(&"moves.agents"));
        assert!(!ready.contains(&crate::moves::AGENTS_STARTING));
        view.served = ["moves"].into();
        view.agent_moves = false;
        let no_agents = view.features();
        assert!(!no_agents.contains(&crate::moves::AGENTS_STARTING));
        assert!(!no_agents.contains(&"moves.agents"));
    }

    /// A computer just started holds back the reads of its conversations (removing its projects
    /// from another computer among them) until they're ready: it says it's starting, so the other
    /// computer doesn't tell you it needs a newer Kuvo. One that doesn't serve them says nothing.
    #[test]
    fn conversation_reads_held_back_while_starting_are_said_to_be_starting() {
        let run = tempfile::tempdir().unwrap();
        let mut view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        view.served = [crate::memory_read::FEATURE, crate::memory_read::PROJECT_REMOVAL_FEATURE, crate::owner_read::FEATURE].into();
        let starting = view.features();
        assert!(starting.contains(&crate::memory_read::STARTING), "{starting:?}");
        assert!(!starting.contains(&crate::memory_read::PROJECT_REMOVAL_FEATURE));
        view.conversation_search = true;
        let ready = view.features();
        assert!(ready.contains(&crate::memory_read::PROJECT_REMOVAL_FEATURE));
        assert!(!ready.contains(&crate::memory_read::STARTING));
        view.served = ["moves"].into();
        view.conversation_search = false;
        assert!(!view.features().contains(&crate::memory_read::STARTING));
    }

    #[test]
    fn the_project_feature_replaces_one_name_in_the_announcement() {
        let run = tempfile::tempdir().unwrap();
        let mut view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        view.served = include_str!("../../kuvo_protocol/FEATURES").lines().collect();
        let announcement = |features: &[&str]| {
            kuvo_wire::mail::Envelope(serde_json::from_value(json!({
                "agents": {"features": features, "list": [], "computer": {"atWork": [], "asking": []}}
            })).unwrap()).encode()
        };
        let starting = view.features();
        assert!(starting.contains(&crate::moves::PROJECTS));
        view.transfers = true;
        view.agent_moves = true;
        let mut names = view.features();
        let now = announcement(&names);
        assert_eq!(names.iter().filter(|&&name| name == crate::moves::PROJECTS).count(), 1);
        // An unchanged announcement reuses its revision instead of repeating the directory.
        assert_eq!(announcement(&view.features()), now);
        let mut without_tool = names.clone();
        without_tool.retain(|&name| name != crate::moves::TOOL_MOVES);
        assert_eq!(now.len(), announcement(&without_tool).len() + 14);
        let before: Vec<_> = names.iter().copied().filter(|&name| name != super::RENTAL_PLACES).collect();
        assert_eq!(now.len(), announcement(&before).len() + 16);
        let before: Vec<_> = names.iter().copied().filter(|&name| name != "sandbox.work").collect();
        assert_eq!(now.len(), announcement(&before).len() + 15);
        let before: Vec<_> = names.iter().copied().filter(|&name| name != read_marks::FEATURE).collect();
        assert_eq!(now.len(), announcement(&before).len() + 21);
        names.retain(|&name| name != crate::moves::PROJECTS);
        assert_eq!(now.len(), announcement(&names).len() + 17);
        names.push("projects.bringBack");
        assert_eq!(now.len() + 4, announcement(&names).len());
    }

    #[test]
    fn a_name_no_computer_reads_is_served_but_not_told() {
        let run = tempfile::tempdir().unwrap();
        let mut view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        view.served = ["vault", "vault.system-key"].into();
        let told = view.features();
        assert!(told.contains(&"vault"));
        assert!(!told.contains(&"vault.system-key"));
    }

    /// Releases up to 0.8.0-beta.60 read the first 300 names. What they look for is among them,
    /// however many a computer serves: here everything Kuvo has a name for.
    #[test]
    fn a_release_that_reads_300_names_finds_what_it_looks_for_in_a_longer_list() {
        let run = tempfile::tempdir().unwrap();
        let mut view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        view.served = include_str!("../../kuvo_protocol/FEATURES").lines().collect();
        (view.work_calls, view.transfers, view.agent_moves) = (true, true, true);
        (view.submission_recovery, view.conversation_search) = (true, true);
        let told = view.features();
        assert!(told.len() > 300, "{} names", told.len());
        let read = &told[..300];
        for name in ["typed.delivery", "typed.draft", "data.queued-device-authority", "data.owner-request", "vault", "wakes", "work-queue.main"] {
            assert!(read.contains(&name), "{name} is past what it reads");
        }
        let first = include_str!("setup_lists/told_first.txt").lines().collect::<Vec<_>>();
        assert!(first.len() <= 300, "{} names told first", first.len());
        for name in told.iter().filter(|name| first.contains(name)) { assert!(read.contains(name), "{name} is past what it reads"); }
    }

    #[tokio::test]
    async fn cached_pages_follow_membership_across_restarts_and_removal() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let file = |key| copy_path(&run, &key, "reads/page.json");
        for key in [[7; 32], [8; 32]] {
            let path = file(key);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"{}").unwrap();
        }
        let mut roster = other_computer();
        roster.here = Some([1; 32]);
        let peers = ResidentPeers::start(home.path(), roster.clone(), None, None, Arc::new(|| 1000)).await.unwrap();
        assert!(file([7; 32]).exists(), "an offline member stays");
        assert!(!file([8; 32]).exists(), "removed before restart");
        let mut reader = peers.reader();
        roster.members.clear();
        let (_send, rosters) = watch::channel(Some(Arc::new(roster)));
        peers.follow_setup_roster(rosters).await;
        while !reader.view().roster.members.is_empty() {
            reader.changed().await.unwrap();
        }
        assert!(!file([7; 32]).exists(), "removed while running");
    }

    #[test]
    fn unread_plans_never_establish_that_nobody_uses_them() {
        let run = tempfile::tempdir().unwrap();
        let resident = Resident::load(run.path().to_owned(), other_computer(), None);
        let mut all = resident.view.accounts(1);
        for computer in &mut all {
            computer.checking = false;
            computer.accounts = Some(Arc::default());
        }
        assert_eq!(lists::accounts::elsewhere(&all), Some(vec![]));
        for row in [json!({"id":"example","state":"unchecked"}), json!({"id":"example","state":"signedOut","metadata":{"unchecked":true}})] {
            all[1].accounts = Some(Arc::new(lists::accounts::Accounts { rows:vec![row], ..Default::default() }));
            assert_eq!(lists::accounts::elsewhere(&all), None);
        }
        all[1].accounts = Some(Arc::new(lists::accounts::Accounts { unread: Some("Still reading providers".into()), ..Default::default() }));
        assert_eq!(lists::accounts::elsewhere(&all), None);
    }

    #[test]
    fn catalogs_without_a_receipt_retry_a_lost_confirmation_until_received() {
        let run = tempfile::tempdir().unwrap();
        let mut roster = other_computer();
        roster.members[0].name = "Alpha".into();
        let mut second = roster.members[0].clone();
        second.key = [9;32];
        second.address = Some([10;16]);
        second.name = "Zulu".into();
        roster.members.push(second);
        let mut catalogs = vec![];
        for (key, address, name) in [(7, 8, "Older"), (9, 10, "Preferred")] {
            let mut catalog = lists::Catalog::default();
            catalog.offered.models.push(serde_json::from_value(json!({
                "providerID":"codex-cli","side":"agents","id":name,"name":name,"aliases":[],"efforts":[]
            })).unwrap());
            let told = lists::ToldModels::new(catalog);
            kept::write(&copy_path(run.path(), &[key;32], MODELS_FILE), &told).unwrap();
            catalogs.push(([key;32], [address;16], told));
        }
        let load = || Resident::load(run.path().to_owned(), roster.clone(), None);
        let mut here = load();
        let now = kuvo_store::now_ms_u64() as i64;
        for (key, from, _) in &catalogs {
            let accounts = lists::accounts::Accounts {rows:vec![json!({"id":"codex-cli","state":"signedIn"})],..Default::default()};
            let list = lists::LocalList {epoch:"e".into(),seq:1,needs_you:Some(vec![]),..Default::default()};
            let mut value = json!(Local {list:Some(list),bots:Some(Default::default()),accounts:Some(Arc::new(accounts)),agent_signed_in:Some(true),..Default::default()}.publication().unwrap());
            value["at"] = json!(now);
            here.receive(relay::Event::Mail {from:*from, key:*key,envelope:envelope(json!({"setupLists":value}))},now).unwrap();
        }
        assert!(here.view.other_models().computers.is_empty());
        for (index, (key, from, told)) in catalogs.into_iter().enumerate() {
            let mail = |body| relay::Event::Mail { from, key, envelope:envelope(body) };
            let same = || mail(json!({"modelsAre":told.fingerprint}));
            assert!(here.receive(same(), now - MODELS_ASKED).unwrap().reply.is_some());
            assert!(here.receive(same(), now - 1).unwrap().reply.is_none());
            assert!(here.receive(same(), now).unwrap().reply.is_some(), "lost confirmation");
            let mut body = json!(told);
            body["at"] = json!(now);
            here.receive(mail(json!({"models":body})), now).unwrap();
            assert_eq!(here.view.models[&key].received, Some(now + index as i64));
            assert!(load().receive(same(), now + MODELS_ASKED).unwrap().reply.is_none());
        }
        let confirmed = load().view.other_models();
        assert_eq!(confirmed.computers.len(), 2);
        assert_eq!(confirmed.computers[0][0]["id"], "Preferred");
    }

    #[test]
    fn model_receipt_order_survives_unrelated_list_updates_and_restart() {
        let run = tempfile::tempdir().unwrap();
        let mut roster = other_computer();
        let mut second = roster.members[0].clone();
        second.key = [9;32];
        second.address = Some([10;16]);
        second.name = "Newer".into();
        roster.members.push(second);
        let mut resident = Resident::load(run.path().to_owned(), roster.clone(), None);
        let now = kuvo_store::now_ms_u64() as i64;
        for (key, addr, name, at) in [(7,8,"Old",now-2),(9,10,"Chosen",now-1)] {
            let mut catalog = lists::Catalog::default();
            catalog.offered.models.push(serde_json::from_value(json!({
                "providerID":"codex-cli","side":"agents","id":name,"name":name,"aliases":[],"efforts":[]
            })).unwrap());
            let mut models = json!(lists::ToldModels::new(catalog));
            models["at"] = json!(at);
            resident.receive(relay::Event::Mail {from:[addr;16],key:[key;32],envelope:envelope(json!({"models":models}))},at).unwrap();
        }
        for (key, addr, at) in [(9,10,now),(7,8,now+1)] {
            let accounts = lists::accounts::Accounts {rows:vec![json!({"id":"codex-cli","state":"signedIn"})],..Default::default()};
            let list = lists::LocalList {epoch:"e".into(),seq:1,needs_you:Some(vec![]),..Default::default()};
            let mut value = json!(Local {list:Some(list),bots:Some(Default::default()),accounts:Some(Arc::new(accounts)),agent_signed_in:Some(true),..Default::default()}.publication().unwrap());
            value["at"] = json!(at);
            resident.receive(relay::Event::Mail {from:[addr;16],key:[key;32],envelope:envelope(json!({"setupLists":value}))},at).unwrap();
        }
        for view in [&resident.view, &Resident::load(run.path().to_owned(),roster,None).view] {
            let offers = view.other_models();
            assert_eq!(offers.computers.len(),2);
            assert_eq!(offers.computers[0][0]["id"],"Chosen");
        }
    }

    #[test]
    fn a_rental_never_holds_another_sandbox_search_even_when_it_leads() {
        let run = tempfile::tempdir().unwrap();
        let mut roster = other_computer();
        roster.main = Some([7; 32]);
        roster.here = Some([5; 32]);
        for key in [1, 3, 4] {
            roster.members.push(crate::directory::Member { key: [key; 32], ..roster.members[0].clone() });
        }
        let mut view = Resident::load(run.path().into(), roster, None).view;
        view.served = [crate::manage::RENTAL_GUEST_FEATURE].into();
        assert_eq!(view.search_holder(), None);
        let say = |view: &mut View, key, features: &[&str]| {
            Arc::make_mut(&mut view.announced).insert(encode(&[key; 32]), Announcement {
                features: Some(features.iter().map(|s| (*s).into()).collect()), ..Default::default()
            });
        };
        for key in [1, 7] { say(&mut view, key, &[crate::manage::RENTAL_GUEST_FEATURE]); }
        assert_eq!(view.search_holder(), None);
        for key in [3, 4] { say(&mut view, key, &["account.plans"]); }
        assert_eq!(view.search_holder(), Some([3; 32]));
        Arc::make_mut(&mut view.roster).main = Some([4; 32]);
        assert_eq!(view.search_holder(), Some([4; 32]));
        view.served = ["account.plans"].into();
        Arc::make_mut(&mut view.roster).main = view.roster.here;
        assert_eq!(view.search_holder(), Some([5; 32]));
    }

    #[test]
    fn a_move_that_cannot_be_kept_is_asked_for_at_once() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        let file = run.path().join("moves/elsewhere.json");
        fs::create_dir_all(&file).unwrap();
        let mail = || relay::Event::Mail {
            from: [8; 16], key: [7; 32], envelope: envelope(json!({"moving":{"moves":[]}})),
        };
        let first = resident.receive(mail(), 12).unwrap();
        let repeat = resident.receive(mail(), 13).unwrap();
        let (_, reply) = first.reply.expect("request a fresh copy after the failed write");
        assert_eq!(reply.0["missing"], json!(["moving"]));
        assert!(repeat.reply.is_none(), "one repair at a time");
        fs::remove_dir(&file).unwrap();
        assert!(resident.receive(mail(), 14).unwrap().reply.is_none());
        assert!(file.is_file());
    }

    #[test]
    fn a_failed_notice_or_activity_write_leaves_the_other_copy_intact() {
        for notice_fails in [true, false] {
            let run = tempfile::tempdir().unwrap();
            let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
            let key = [7; 32];
            let blocked = if notice_fails {
                copy_path(run.path(), &key, NOTICE_FILE)
            } else {
                run.path().join("activity").join(format!("{}.json", encode(&key)))
            };
            fs::create_dir_all(&blocked).unwrap();
            let mail = || relay::Event::Mail { from: [8; 16], key, envelope: envelope(json!({
                "activity":{"at":12,"part":0,"total":1,"rows":[]},
                "noticeCopy":{"at":12,"telling":true,"notices":[]}
            })) };
            let received = resident.receive(mail(), 12);
            assert_eq!(resident.view.activities.contains_key(&key), notice_fails);
            assert_eq!(resident.view.notice_copies.contains_key(&key), !notice_fails);
            received.unwrap();
            fs::remove_dir(blocked).unwrap();
            resident.receive(mail(), 13).unwrap();
            assert_eq!(resident.view.activities[&key].at, 12);
            assert_eq!(resident.view.notice_copies[&key].at, 12);
        }
    }

    #[test]
    fn a_question_arrives_even_when_the_announcement_cannot_be_kept() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        let mail = |value| relay::Event::Mail { from: [8; 16], key: [7; 32], envelope: envelope(value) };
        let file = run.path().join("peer-agents.json");
        fs::create_dir_all(&file).unwrap();
        let joined = json!({
            "agents":{"at":12, "list":[], "computer":{"kuvo":"0.8.0"}},
            "noticeCopy":{"at":12, "telling":true, "notices":[{"id":"ntc_question","at":12,
                "notice":{"category":"question","data":{"session":"ses_check","request":"q_check"}}}]}
        });
        let received = resident.receive(mail(joined.clone()), 12);
        let id = encode(&[7; 32]);
        assert!(!resident.view.announced.contains_key(&id));
        assert!(resident.view.merged_notices(12).notices.iter().any(|row| row.id == "ntc_question"));
        received.unwrap();
        fs::remove_dir(file).unwrap();
        resident.receive(mail(joined), 13).unwrap();
        assert_eq!(resident.view.announced[&id].at, 12);
        assert_eq!(resident.view.merged_notices(13).notices.iter().filter(|row| row.id == "ntc_question").count(), 1);
    }

    #[test]
    fn a_question_arrives_even_when_the_list_journal_cannot_be_written() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        let mail = |value| relay::Event::Mail { from: [8; 16], key: [7; 32], envelope: envelope(value) };
        let list = lists::LocalList { epoch: "one".into(), seq: 1, needs_you: Some(vec![]), ..Default::default() };
        let first = Local { list: Some(list), ..Default::default() }.publication().unwrap();
        let mut full = serde_json::to_value(&first).unwrap();
        full["at"] = json!(11);
        resident.receive(mail(json!({"setupLists":full})), 11).unwrap();
        let mut second = first.clone();
        second.pull_reason = Some("signed out".into());
        let journal = copy_path(run.path(), &[7; 32], "lists-deltas-v1.jsonl");
        fs::create_dir_all(&journal).unwrap();
        let joined = json!({
            "setupListsDelta":delta::Delta::between(&first, &second, 11, 12),
            "noticeCopy":{"at":12, "telling":true, "notices":[{"id":"ntc_question","at":12,
                "notice":{"category":"question","data":{"session":"ses_check","request":"q_check"}}}]}
        });
        let received = resident.receive(mail(joined.clone()), 12);
        assert_eq!(resident.view.lists[&[7; 32]].at, 11);
        assert!(resident.view.merged_notices(12).notices.iter().any(|row| row.id == "ntc_question"));
        assert!(received.unwrap().list_reply.is_none());
        fs::remove_dir(journal).unwrap();
        resident.receive(mail(joined), 13).unwrap();
        assert_eq!(resident.view.lists[&[7; 32]].at, 12);
        assert_eq!(resident.view.merged_notices(13).notices.iter().filter(|row| row.id == "ntc_question").count(), 1);
    }

    fn other_computer() -> Roster {
        let other = crate::directory::Member {
            id: None, key: [7; 32], address: Some([8; 16]), name: "Other".into(),
            kind: crate::session::ComputerKind::Machine,
        };
        Roster { here: None, name: "Here".into(), main: None, members: vec![other] }
    }

    /// A computer's conversations, as its own list has them: its two bots, one at work and one
    /// quiet since before every other conversation, and those given (id and facts), each later
    /// than the one before it.
    fn with_two_bots(view: &mut View, others: impl IntoIterator<Item = (String, Value)>) {
        let row = |kind: &str, title: &str, updated: u64, more: Value| {
            let mut facts = json!({
                "kind": kind, "directory": "/work/app", "created": 1, "updated": updated, "title": title,
            });
            facts.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            Arc::new(serde_json::from_value::<lists::LocalSession>(json!({"facts": facts, "place": "bridge"})).unwrap())
        };
        let mut list = lists::LocalList { epoch: "fixture".into(), seq: 1, needs_you: Some(vec![]), ..Default::default() };
        list.sessions.insert("ses_lead".into(), row("bot", "Lead", 9_000, json!({"running": true})));
        list.sessions.insert("ses_quiet".into(), row("bot", "Quiet", 2, json!({})));
        for (n, (id, facts)) in others.into_iter().enumerate() {
            let kind = facts["kind"].as_str().unwrap_or("chat").to_owned();
            let title = facts["title"].as_str().unwrap_or("Task").to_owned();
            list.sessions.insert(id, row(&kind, &title, 100 + n as u64, facts));
        }
        let bots = serde_json::from_value(json!({
            "bot_lead": {"session": "ses_lead", "name": "Lead", "job": "Leads the work.",
                "now": {"asking": 0, "working": 1, "state": "working", "since": 1}},
            "bot_quiet": {"session": "ses_quiet", "name": "Quiet", "job": "Keeps watch.",
                "now": {"asking": 0, "working": 0, "state": "idle", "since": 1}},
        })).unwrap();
        hold(view, Local { list: Some(list), bots: Some(bots), ..Local::default() });
    }

    fn hold(view: &mut View, local: Local) {
        view.local_lists = local.publication().map(Arc::new);
        view.local = Arc::new(local);
    }

    /// `from` tells `to` of its agents, beside `owns`, in one mail: the bots `to` then lists of it.
    fn tell(from: &View, to: &mut View, owns: &str, at: Millis) -> Vec<String> {
        let mut state = fit_announcement(json!({
            "list": from.told_agents_here(at), "owns": owns, "features": from.features(), "computer": {"working": 1},
        }));
        state["at"] = json!(at);
        let mail = envelope(json!({"at": at, "agents": state}));
        assert!(mail.encode().len() <= MAX_PLAINTEXT, "it fits in a mail");
        take(to, mail.0["agents"].clone(), at)
    }

    fn take(to: &mut View, agents: Value, at: Millis) -> Vec<String> {
        let peer = to.roster.members[0].clone();
        let told = to.incoming_announcement(&peer, agents, at).expect("a newer announcement");
        Arc::make_mut(&mut to.announced).insert(encode(&peer.key), told);
        let mut bots: Vec<_> = to.bots_told(at).iter()
            .flat_map(|told| told.bots.iter().map(|bot| bot.session.clone()))
            .collect();
        bots.sort();
        bots
    }

    /// A bot quiet for hours, on a computer whose other bot starts conversation after
    /// conversation, stays in the list your other computers have of it. Only the latest 120 were
    /// told, so it was drawn there as if it had been deleted.
    #[test]
    fn a_quiet_bot_stays_listed_on_another_computer_until_its_deleted() {
        let (run_here, run_there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut here = Resident::load(run_here.path().to_owned(), other_computer(), None).view;
        let mut there = Resident::load(run_there.path().to_owned(), other_computer(), None).view;
        let tasks = |count: usize| (0..count).map(|n| (format!("ses_task{n}"), json!({"title": format!("Task {n}")})));
        let both = ["ses_lead", "ses_quiet"];

        with_two_bots(&mut here, tasks(3));
        assert_eq!(tell(&here, &mut there, "", 1_000), both);
        // Many newer conversations: both bots, then the latest of the others, latest first.
        with_two_bots(&mut here, tasks(300));
        assert_eq!(tell(&here, &mut there, "", 2_000), both);
        let told = here.announced_agents();
        assert_eq!(told.len(), 120);
        assert_eq!(told[2].session, "ses_task299");
        assert_eq!(told[119].session, "ses_task182");
        // Its conversations that only work in a bot's folder are no bots of its own.
        with_two_bots(&mut here, (0..150).map(|n| {
            (format!("ses_folder{n}"), json!({"kind": "bot", "bot": "bot_lead"}))
        }));
        let told = here.announced_agents();
        assert_eq!([&*told[0].session, &*told[1].session], both);
        // It starts again: it says so without a list, and what it told before stays.
        with_two_bots(&mut here, tasks(300));
        tell(&here, &mut there, "", 3_000);
        let starting = json!({"at": 4_000, "features": ["sessions.starting"], "computer": {}});
        assert_eq!(take(&mut there, starting, 4_000), both);
        assert_eq!(tell(&here, &mut there, "", 5_000), both);

        // Deleted there: gone here with the next list, the other bot as it was.
        let mut local = (*here.local).clone();
        local.list.as_mut().unwrap().sessions.remove("ses_quiet");
        local.bots.as_mut().unwrap().remove("bot_quiet");
        hold(&mut here, local);
        assert_eq!(tell(&here, &mut there, "", 6_000), ["ses_lead"]);
    }

    /// A bot being moved away takes no messages here, and your other computers are told of it as
    /// before (so nothing is sent for it) until this computer lets it go.
    #[test]
    fn a_bot_moving_away_stays_told_of_until_its_let_go() {
        use crate::directory::{MoveLocation, RecordScope};
        let run = tempfile::tempdir().unwrap();
        let mut here = Resident::load(run.path().to_owned(), other_computer(), None).view;
        with_two_bots(&mut here, [("ses_task".into(), json!({"title": "Task"}))]);
        let told = |view: &View| json!(view.told_agents_here(5_000)).as_array().unwrap().clone();
        let before = told(&here);
        assert_eq!(before, *json!(here.announced_agents()).as_array().unwrap());

        // Held for its move, with a chat that moves too: a chat that's held isn't told of.
        let mut local = (*here.local).clone();
        local.ownership.frozen.extend(["ses_quiet".to_owned(), "ses_task".to_owned()]);
        hold(&mut here, local);
        assert_eq!(told(&here), before[..2]);
        assert_eq!(here.announced_agents().iter().map(|agent| &*agent.session).collect::<Vec<_>>(), ["ses_lead"]);

        // It went, its new computer not heard yet; then its new computer was.
        let mut local = (*here.local).clone();
        local.list.as_mut().unwrap().sessions.remove("ses_quiet");
        local.ownership.journal.insert((RecordScope::Session, "ses_quiet".into()), MoveLocation {
            key: here.roster.members[0].key, departed_at: Some(4_000), retiring: false,
        });
        hold(&mut here, local.clone());
        let mut left = told(&here);
        left.sort_by_key(|agent| agent["session"].to_string());
        assert_eq!(left, before[..2]);
        local.bots.as_mut().unwrap().remove("bot_quiet");
        hold(&mut here, local);
        assert_eq!(told(&here), before[..1]);
    }

    #[test]
    fn a_deleted_bot_is_not_advertised_by_a_lingering_session_after_restart() {
        let (owner, peer) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let start = || Resident::load(owner.path().to_owned(), other_computer(), None).view;
        let mut here = start();
        let mut there = Resident::load(peer.path().to_owned(), other_computer(), None).view;
        with_two_bots(&mut here, []);
        assert_eq!(tell(&here, &mut there, "", 1_000), ["ses_lead", "ses_quiet"]);

        // The folder is gone, but conversation cleanup is still pending on restart.
        let mut restarted = start();
        with_two_bots(&mut restarted, [("ses_quiet".into(), json!({"kind":"bot","bot":"bot_quiet"}))]);
        let mut local = (*restarted.local).clone();
        local.bots.as_mut().unwrap().remove("bot_quiet");
        hold(&mut restarted, local);
        assert_eq!(tell(&restarted, &mut there, "", 2_000), ["ses_lead"]);
    }

    /// The list is cut too when it doesn't fit in a mail: its conversations go, not its bots.
    #[test]
    fn a_quiet_bot_stays_listed_when_the_mail_is_full() {
        let (run_here, run_there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut here = Resident::load(run_here.path().to_owned(), other_computer(), None).view;
        let mut there = Resident::load(run_there.path().to_owned(), other_computer(), None).view;
        // (Fewer than 120, so only the mail's size cuts them.)
        with_two_bots(&mut here, (0..60).map(|n| (format!("ses_task{n}"), json!({"title": "t".repeat(900)}))));
        let owns = "a".repeat(30_000);
        assert_eq!(tell(&here, &mut there, &owns, 1_000), ["ses_lead", "ses_quiet"]);
        let kept = &there.announced[&encode(&[7; 32])];
        assert!((3..62).contains(&kept.list.len()), "{} listed", kept.list.len());
        assert_eq!(kept.owns.as_deref(), Some(owns.as_str()));
        assert_eq!(kept.list[1].about.as_deref(), Some("Keeps watch."));

        // Bots alone too much for it: they're told without their jobs.
        let bot = |id: &str| json!({
            "session": format!("ses_{id}"), "name": id, "kind": "bot", "id": format!("bot_{id}"), "about": "j".repeat(20_000),
        });
        let mut state = fit_announcement(json!({
            "at": 2_000, "list": [bot("lead"), bot("quiet")], "owns": owns, "computer": {"working": 1},
        }));
        assert!(state["list"][0].get("about").is_none());
        assert_eq!(state["owns"], json!(owns));
        state["at"] = json!(2_000);
        assert_eq!(take(&mut there, state, 2_000), ["ses_lead", "ses_quiet"]);
    }

    /// Mail to a computer that's away comes back unreachable again and again: what's known of
    /// reaching it doesn't change, so that part of the view isn't replaced, and no one is told
    /// (#5276).
    #[test]
    fn a_computer_away_again_replaces_nothing() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        resident.receive(relay::Event::Unreachable([8; 16]), 1_000).unwrap();
        let away = resident.view.reach.clone();
        assert_eq!(away.away_since(&encode(&[7; 32])), Some(1_000));
        resident.receive(relay::Event::Unreachable([8; 16]), 2_000).unwrap();
        assert!(Arc::ptr_eq(&away, &resident.view.reach), "the same reach");
    }

    /// A computer's accounts come with its lists and their changes. Just restarted, it hasn't read
    /// them yet: how they were stays, said to be checked. One from before accounts were told is
    /// said to be that, and isn't sent this one's.
    #[test]
    fn a_computers_accounts_are_kept_while_it_reads_them_again() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        let mail = |value| relay::Event::Mail { from: [8; 16], key: [7; 32], envelope: envelope(value) };
        let there = |resident: &Resident, now| resident.view.accounts(now).pop().unwrap();
        let signed_in = |who: &str| Some(Arc::new(lists::accounts::Accounts {
            rows: vec![json!({"id": "codex-cli", "name": "Codex", "state": "signedIn", "metadata": {"accountShortName": who}})],
            ..Default::default()
        }));
        let list = lists::LocalList { epoch: "e".into(), seq: 1, needs_you: Some(vec![]), ..Default::default() };
        let told = |accounts| Local { list: Some(list.clone()), bots: Some(Default::default()), accounts, ..Default::default() }.publication().unwrap();
        let full = |lists: &Lists, at: Millis| {
            let mut value = serde_json::to_value(lists).unwrap();
            value["at"] = json!(at);
            json!({"setupLists": value})
        };

        // (Of the two, this one is first. Its own aren't read yet either.)
        let here = resident.view.accounts(1);
        assert_eq!(here.iter().map(|each| each.origin.here).collect::<Vec<_>>(), [true, false]);
        assert!(here[0].checking);

        let features = resident.view.features();
        assert!(features.contains(&lists::accounts::FEATURE));
        resident.receive(mail(json!({"agents": {"at": 10, "list": [], "features": features}})), 10).unwrap();
        assert_eq!((there(&resident, 10).accounts, there(&resident, 10).checking), (None, true), "not heard of yet");
        let first = told(signed_in("sam@example.test"));
        resident.receive(mail(full(&first, 11)), 11).unwrap();
        assert_eq!((there(&resident, 11).accounts, there(&resident, 11).checking), (signed_in("sam@example.test"), false));
        let second = told(signed_in("kim@example.test"));
        resident.receive(mail(json!({"setupListsDelta": delta::Delta::between(&first, &second, 11, 12)})), 12).unwrap();
        assert_eq!(there(&resident, 12).accounts, signed_in("kim@example.test"));

        // It starts again.
        resident.receive(mail(full(&told(None), 20)), 20).unwrap();
        assert_eq!((there(&resident, 20).accounts, there(&resident, 20).checking), (signed_in("kim@example.test"), true));
        resident.receive(mail(json!({"setupListsDelta": delta::Delta::between(&told(None), &second, 20, 21)})), 21).unwrap();
        assert!(!there(&resident, 21).checking);

        let older: Vec<_> = features.iter().filter(|name| **name != lists::accounts::FEATURE).collect();
        let mut before = Resident::load(tempfile::tempdir().unwrap().path().to_owned(), other_computer(), None);
        before.receive(mail(json!({"agents": {"at": 10, "list": [], "features": older}})), 10).unwrap();
        let said = there(&before, 10);
        assert!(said.older && !said.checking && said.accounts.is_none());
        let lists = Arc::new(second);
        let sent = |known: &Announcement| publish::lists_for(known, &lists, &mut Default::default()).accounts.is_some();
        assert!(!sent(&before.view.announced[&encode(&[7; 32])]));
        assert!(sent(&resident.view.announced[&encode(&[7; 32])]));
    }

    /// What was asked on a computer comes with its lists and their changes, and stays while it's away.
    /// One from before it was told is said to be that, and isn't sent this one's.
    #[test]
    fn what_was_asked_on_a_computer_is_told_and_an_older_one_is_said_to_be_that() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        let mail = |value| relay::Event::Mail { from: [8; 16], key: [7; 32], envelope: envelope(value) };
        let there = |resident: &Resident, now| resident.view.asked(now).pop().unwrap();
        let week = |times: u64| Some(Arc::new(lists::asked::Week {
            asked: vec![serde_json::from_value(json!({"action": "shell", "resource": "npm test *", "project": "web-shop", "days": {"2026-12-24": times}})).unwrap()],
            unread: false,
        }));
        let list = lists::LocalList { epoch: "e".into(), seq: 1, needs_you: Some(vec![]), ..Default::default() };
        let told = |asked| Local { list: Some(list.clone()), bots: Some(Default::default()), asked, ..Default::default() }.publication().unwrap();
        let features = resident.view.features();
        resident.receive(mail(json!({"agents": {"at": 10, "list": [], "features": features}})), 10).unwrap();
        assert!(there(&resident, 10).week.is_none() && !there(&resident, 10).older, "not heard of yet");
        let first = told(week(3));
        let mut value = serde_json::to_value(&first).unwrap();
        value["at"] = json!(11);
        resident.receive(mail(json!({"setupLists": value})), 11).unwrap();
        assert_eq!(there(&resident, 11).week, week(3));
        let second = told(week(4));
        resident.receive(mail(json!({"setupListsDelta": delta::Delta::between(&first, &second, 11, 12)})), 12).unwrap();
        assert_eq!(there(&resident, 12).week, week(4));
        let later = there(&resident, 12 + 86_400_000);
        assert!(later.origin.standing.away() && later.week == week(4));

        let older: Vec<_> = features.iter().filter(|name| **name != lists::asked::FEATURE).collect();
        let mut before = Resident::load(tempfile::tempdir().unwrap().path().to_owned(), other_computer(), None);
        before.receive(mail(json!({"agents": {"at": 10, "list": [], "features": older}})), 10).unwrap();
        assert!(there(&before, 10).older);
        let lists = Arc::new(second);
        let sent = |known: &Announcement| publish::lists_for(known, &lists, &mut Default::default()).asked.is_some();
        assert!(!sent(&before.view.announced[&encode(&[7; 32])]));
        assert!(sent(&resident.view.announced[&encode(&[7; 32])]));
    }

    #[test]
    fn a_returning_guest_confirms_its_workers_before_work() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        let key = [7; 32];
        let id = encode(&key);
        let mail = |value| relay::Event::Mail { from: [8; 16], key, envelope: envelope(value) };
        resident.receive(mail(json!({"agents":{"at":10,"list":[],
            "features":[crate::manage::RENTAL_GUEST_FEATURE,"moves","moves.projects"]}})), 10).unwrap();
        assert!(resident.view.confirmed_announcement(&id).is_some());
        resident.receive(relay::Event::Unreachable([8; 16]), 11).unwrap();
        assert!(resident.view.away(&key));
        // The new process can ask for our directory before it has attached its move worker.
        resident.receive(mail(json!({"ask":"agents"})), 12).unwrap();
        assert!(!resident.view.away(&key));
        assert!(resident.view.advertises(&key, "moves"));
        assert!(resident.view.confirmed_announcement(&id).is_none());
        resident.receive(mail(json!({"agentsAt":10})), 13).unwrap();
        assert_eq!(resident.view.confirmed_announcement(&id).unwrap().received_at, Some(13));
    }

    #[test]
    fn a_restart_waits_for_current_usage_capabilities_before_offering_history() {
        let run = tempfile::tempdir().unwrap();
        let start = || Resident::load(run.path().to_owned(), other_computer(), None);
        let mail = |value| relay::Event::Mail {
            from: [8; 16], key: [7; 32], envelope: envelope(value),
        };
        let id = encode(&[7; 32]);
        let mut resident = start();
        resident.receive(mail(json!({"agents":{"at":10,"list":[],"features":[]}})), 10).unwrap();
        assert!(!resident.view.confirmed_announcement(&id).unwrap().supports(USAGE_FALLBACK_REVISION));
        let mut restarted = start();
        assert!(restarted.view.confirmed_announcement(&id).is_none());
        restarted.receive(mail(json!({"agentsAt":10})), 11).unwrap();
        assert!(!restarted.view.confirmed_announcement(&id).unwrap().supports(USAGE_FALLBACK_REVISION));
        let features = resident.view.features();
        restarted.receive(mail(json!({"agents":{"at":12,"list":[],"features":features}})), 12).unwrap();
        assert!(restarted.view.confirmed_announcement(&id).unwrap().supports(USAGE_FALLBACK_REVISION));
    }

    #[test]
    fn a_restart_keeps_confirmed_activity_and_notices_but_rechecks_merged_marks() {
        let run = tempfile::tempdir().unwrap();
        let start = || Resident::load(run.path().to_owned(), other_computer(), None);
        let mail = |value| relay::Event::Mail {
            from: [8; 16], key: [7; 32], envelope: envelope(value),
        };
        let mut resident = start();
        resident.receive(mail(json!({
            "activity":{"at":10,"part":0,"total":1,"rows":[
                {"session":"ses_task","state":"working","title":"Check"}
            ]},
            "noticeCopy":{"at":11,"notices":[],"telling":true},
            "noticeMarks":{"at":12,"marks":{"ntc_one":{"state":"seen"}}}
        })), 12).unwrap();
        let now = 12 + 31 * 60_000;
        let check = json!({"activity":{"same":10},"noticeAt":11,"noticeMarksAt":12});
        assert!(resident.receive(mail(check.clone()), now).unwrap().reply.is_none());
        // The minutes after that save nothing, until it's been a few.
        let kept = || [copy_path(run.path(), &[7; 32], "notices-changes-v1.jsonl"), run.path().join("activity").join(format!("{}.json", encode(&[7; 32])))]
            .map(|file| fs::read(file).unwrap());
        let before = kept();
        assert!(resident.receive(mail(check.clone()), now + 60_000).unwrap().reply.is_none());
        assert_eq!(kept(), before);
        assert!(resident.receive(mail(check.clone()), now + HEARD_EVERY).unwrap().reply.is_none());
        assert!(kept().iter().zip(&before).all(|(now, before)| now != before));
        let mut restarted = start();
        assert_eq!(restarted.view.activity(Some("ses_task"), None, false, now).working, 1);
        let other = restarted.view.merged_notices(now).origins.into_iter()
            .find(|o| o.computer.name == "Other").unwrap();
        assert!(other.telling && !other.away);
        let reply = restarted.receive(mail(check.clone()), now).unwrap().reply.unwrap();
        assert_eq!(reply.1.0["ask"], "copies");
        restarted.receive(mail(json!({"noticeMarks":{"at":12,"marks":{"ntc_one":{"state":"seen"}}}})), now).unwrap();
        assert!(restarted.receive(mail(check), now).unwrap().reply.is_none());
    }

    #[test]
    fn a_plan_hint_survives_the_senders_clock_going_backwards() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        for (at, hint) in [(100_000, "account-one"), (1, "account-two"), (0, "-")] {
            resident.receive(relay::Event::Mail {
                from: [8; 16], key: [7; 32], envelope: envelope(json!({"at":at,"planHint":hint})),
            }, 100_000).unwrap();
            assert_eq!(resident.view.plan_hints[&[7; 32]], hint);
        }
    }

    #[test]
    fn an_archive_heartbeat_confirms_only_the_copy_we_have() {
        let run = tempfile::tempdir().unwrap();
        let mut resident = Resident::load(run.path().to_owned(), other_computer(), None);
        let mail = |value| relay::Event::Mail {
            from: [8; 16],
            key: [7; 32],
            envelope: envelope(value),
        };
        resident
            .receive(mail(json!({"archiveCopy":{"at":10,"groups":[]}})), 10)
            .unwrap();
        let now = 10 + crate::reach::COPY_QUIET_AFTER + 1;
        let confirmed = resident.receive(mail(json!({"archiveAt":10})), now).unwrap();
        assert!(confirmed.reply.is_none());
        assert_eq!(resident.view.archives(now)[0].standing, Standing::Live);
        let missed = resident.receive(mail(json!({"archiveAt":20})), now + 1).unwrap();
        assert_eq!(missed.reply.unwrap().1.0["ask"], "archive");
    }

    /// An old notice publication is not evidence that an otherwise answering computer is away.
    #[test]
    fn a_notice_copy_goes_away_only_when_its_computer_goes_quiet() {
        let run = tempfile::tempdir().unwrap();
        let mut view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        assert_eq!(view.next_shown_change(1_000), None);
        let row = |version: &str, at: i64| serde_json::from_value(json!({
            "id": format!("codex-available-{version}"), "at": at,
            "notice": { "category": "update", "title": "Codex update", "data": {
                "notice": format!("codex-available-{version}"), "pending": "1",
                "service": "codex", "version": version, "update": "available"
            } }
        })).unwrap();
        let notices = History { notices: vec![row("0.172.0", 999), row("0.173.0", 1_000), row("0.173.0", 1_000)], telling: true };
        view.notice_copies.insert([7; 32], Arc::new(Copy::new(1_000, 1_000, notices)));
        let now = 1_000 + crate::reach::COPY_QUIET_AFTER + 1;
        let key = encode(&[7; 32]);
        Arc::make_mut(&mut view.announced).insert(key.clone(), Announcement {
            at: now, heard: Some(now), ..Announcement::default()
        });
        let other = || view.merged_notices(now).origins.into_iter().find(|o| o.computer.name == "Other").unwrap();
        assert!(!other().away, "another message from the computer proves it is answering");
        assert!(other().telling);
        let rows = view.merged_notices(now).notices;
        assert_eq!(rows.len(), 1, "only the newest notice of the answering computer");
        assert_eq!(rows[0].notice.data.as_ref().unwrap()["version"], "0.173.0");
        assert_eq!(rows[0].notice.subtitle.as_deref(), Some("Other"));
        assert!(!rows[0].away);
        assert!(!rows[0].notice.data.as_ref().unwrap().contains_key("awayReason"));
        assert_eq!(view.next_shown_change(now), Some(now + 30 * 60_000 + 1));
        Arc::make_mut(&mut view.reach).unreachable(run.path(), &key, now).unwrap();
        let away = view.merged_notices(now + 60_001).origins.into_iter().find(|o| o.computer.name == "Other").unwrap();
        assert!(away.away);
        assert!(!away.telling);
        let rows = view.merged_notices(now + 60_001).notices;
        assert!(rows[0].away);
        assert_eq!(rows[0].notice.data.as_ref().unwrap()["awayReason"], "It may be asleep or offline.");
    }

    /// Vault requests that couldn't be read at the start: the bell never passes for one with
    /// nothing waiting, here or on the computers it's published to, however long ago that was.
    #[test]
    fn the_bell_says_when_the_vaults_requests_couldnt_be_read() {
        const WHY: &str = "Couldn't read the vault's requests.";
        let run = tempfile::tempdir().unwrap();
        let mut view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        let now = 24 * 60 * 60_000;
        let unreadable = notices::LiveRequests { unreadable: Some((WHY.into(), 1_000)), ..Default::default() };
        view.live_requests = Some(Arc::new(unreadable));
        let frame = view.merged_notices(now);
        let rows = frame.bell.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].title.as_str(), rows[0].detail.as_str()), ("Vault", WHY));
        assert!(rows[0].action.is_none(), "it opens nothing");
        assert_eq!(frame.clearable.and_then(|count| count.as_u64()), Some(0), "it stays while it's so");
        let published = view.notices(now);
        assert_eq!(published.notices.len(), 1);

        // Read again at the next start: the row goes.
        view.live_requests = Some(Arc::new(notices::LiveRequests::default()));
        assert!(view.merged_notices(now).bell.unwrap().is_empty());

        // Another computer's, as it published it.
        view.notice_copies.insert([7; 32], Arc::new(Copy::new(now, now, published)));
        let rows = view.merged_notices(now).bell.unwrap();
        assert_eq!((rows.len(), rows[0].detail.as_str()), (1, WHY));
    }

    /// Letters wait on the view and on what was told of this computer's agents. That telling
    /// stops with the relay; the view, and the letters' wait, go on (#5276).
    #[test]
    fn letters_wait_on_when_what_was_told_of_the_agents_stops() {
        use futures_util::FutureExt;
        let run = tempfile::tempdir().unwrap();
        let view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        let (views, watched) = watch::channel(Arc::new(view.clone()));
        let (told, agent_mail) = watch::channel(AgentMail::new());
        let mut reader = Reader { heartbeat: Arc::default(), views: watched, agent_mail, clock: Arc::new(|| 0), run: Arc::new(run.path().to_owned()), wakes: Wakes::default() };
        drop(told);
        assert!(reader.changed_or_agents_told().now_or_never().is_none(), "still waiting");
        views.send_replace(Arc::new(view));
        assert!(matches!(reader.changed_or_agents_told().now_or_never(), Some(Ok(()))), "the view changed");
    }

    /// A watch made after a change waits for the next one, and each change is seen once: a
    /// reader cloned from one that hadn't caught up returned the old change again and again,
    /// spinning the Marketplace's check loop on every box with another computer.
    #[tokio::test]
    async fn a_change_watch_waits_for_changes_after_it_was_made_and_sees_each_once() {
        use futures_util::FutureExt;
        let run = tempfile::tempdir().unwrap();
        let view = Resident::load(run.path().to_owned(), other_computer(), None).view;
        let (views, watched) = watch::channel(Arc::new(view.clone()));
        let (_, agent_mail) = watch::channel(AgentMail::new());
        let reader = Reader { heartbeat: Arc::default(), views: watched, agent_mail, clock: Arc::new(|| 0), run: Arc::new(run.path().to_owned()), wakes: Wakes::default() };
        let mut changed = view.clone();
        changed.relay_connected = !view.relay_connected;
        views.send_replace(Arc::new(changed));
        let (mut watch, mut another) = (reader.watch(), reader.watch());
        assert!(watch.changed().now_or_never().is_none(), "a watch returned a change from before it was made");
        views.send_replace(Arc::new(view.clone()));
        assert!(matches!(watch.changed().await, Ok(())), "the view changed");
        assert!(watch.changed().now_or_never().is_none(), "a watch returned the same change twice");
        assert!(matches!(another.changed().now_or_never(), Some(Ok(()))), "one watch took the change from another");
    }

    /// A box just restarted, its own bots not read yet: it still says it takes your other
    /// computers' bots with their lists, or they'd send theirs without them and its copies of
    /// them would lose them (their bots gone for a while after each switch, #5142).
    #[test]
    fn a_restarted_box_takes_the_others_bots_before_its_own_are_read() {
        let run = tempfile::tempdir().unwrap();
        let roster = Roster { here: None, name: "Here".into(), main: None, members: vec![] };
        let resident = Resident::load(run.path().to_owned(), roster, None);
        assert!(resident.view.local.bots.is_none());
        assert!(resident.view.features().contains(&lists::BOT_FEATURE));
    }
}

#[cfg(all(test, unix))]
mod move_expiry_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::{directory::Member, session::ComputerKind};

    fn member(key: ComputerKey, name: &str) -> Member {
        Member { id: None, key, address: None, name: name.into(), kind: ComputerKind::Machine }
    }

    /// Ending another computer's move notice that can't be saved (a full or read-only disk) is
    /// tried again a second later, while the lists take their changes meanwhile: the loop once
    /// slept that second each time, holding every change up.
    #[tokio::test(start_paused = true)]
    async fn the_lists_take_changes_while_an_ended_move_notice_cant_be_saved() {
        let home = tempfile::tempdir().unwrap();
        let moves = home.path().join("run/moves");
        std::fs::create_dir_all(&moves).unwrap();
        let (peer, other) = ([2; 32], [3; 32]);
        let roster = Roster {
            here: Some([1; 32]),
            name: "Here".into(),
            main: None,
            members: vec![member(peer, "Source"), member(other, "Destination")],
        };
        let moving = json!({"moves": [{
            "id": "mov_quiet", "kind": "chat", "thing": "ses_quiet", "name": "Notes",
            "from": kuvo_wire::keys::encode(&peer), "to": kuvo_wire::keys::encode(&other),
            "role": "from", "stage": "copying", "sessions": ["ses_quiet"],
        }]});
        let told_at = 1_000;
        crate::moves::Notices::default()
            .take(&home.path().join("run"), &roster, peer, moving, told_at)
            .unwrap();
        // (Past its three minutes, in a folder that can't be written.)
        let unwritable = Unwritable::make(&moves);
        if std::fs::write(moves.join("probe"), "").is_ok() {
            // (Run as root, the folder can still be written: there's nothing to show.)
            eprintln!("skipped: the read-only folder can be written here");
            return;
        }
        let clock: Clock = Arc::new(move || told_at + 180_001);
        let peers = ResidentPeers::start(home.path(), roster, None, None, clock).await.unwrap();
        let began = tokio::time::Instant::now();
        for n in 0..10 {
            let versions = LocalVersions { version: Some(format!("0.9.{n}")), ..Default::default() };
            peers.announce_versions(versions).await.unwrap();
        }
        let took = began.elapsed();
        assert!(took < Duration::from_secs(1), "ten changes took {took:?}");
        // Once it can be written again, the next try (within its second) saves the notice ended.
        drop(unwritable);
        tokio::time::sleep(EXPIRY_RETRY + Duration::from_millis(100)).await;
        peers.announce_versions(LocalVersions::default()).await.unwrap();
        assert_eq!(crate::moves::Notices::load(&home.path().join("run")).next_expiry(), None);
    }

    /// A folder that can't be written, until it's dropped (a failed test included).
    struct Unwritable(std::path::PathBuf);

    impl Unwritable {
        fn make(folder: &std::path::Path) -> Self {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o555)).unwrap();
            Self(folder.to_owned())
        }
    }

    impl Drop for Unwritable {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
}
