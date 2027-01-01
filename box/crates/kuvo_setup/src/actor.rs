use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::Arc,
    time::Duration,
};

use kuvo_peers::{
    directory::{Member, Roster},
    relay,
    session::{BoxHello, ComputerKind as PeerKind},
};
use kuvo_server::ssh::{Grant, IdentityRefusal, Pairings};
use kuvo_wire::{
    documents::{self, Document, Kind, Parts},
    keys::{decode_exact, encode},
};
use serde_json::{Value, json};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
    time::Instant,
};

use crate::{
    Error, checkpoint, edits, installer, lease, mac_host,
    model::{
        ComputerKind, Identity, Link, Membership, Position, Role, Setup, SharedKind, safe_token,
        validate_position, validate_shared,
    },
    object, preferences, random,
    storage::Files,
};

mod activity;
mod adding;
pub(crate) mod computer_requests;
mod device_access;
mod edit_delivery;
mod handover;
mod manage_facts;
mod marketplace;
pub(crate) mod primary_bot;
mod vault_catalog;
mod model_stars;
mod predecessor;
mod put_back;
pub(crate) mod removal;
mod replication;
pub mod analytics;
mod changed_alone;
mod changes;
pub mod instructions;
pub(crate) mod subagents;
mod queue_use;
pub(crate) mod work_queue;
mod startup;
pub(crate) use startup::*;
mod view;
pub(crate) use view::*;
mod turns;
pub(crate) use removal::{Unlink, released, untold::phone as removed_untold};

pub use device_access::{ManagedDeviceChange, ManagedDeviceGrant, ManagedDeviceSave};
use handover::{Handover, HandoverReply};
pub use marketplace::MarketplaceSetup;
pub use vault_catalog::{VaultCatalogChanges, VaultSetup};
pub use model_stars::ModelStar;
pub use work_queue::{
    AcceptedQueueLabels, LabelsNotSaved, QueueLabel, QueueLabelLibrary, MOST_LABELS, QueueNumberAllocation, QueueNumberLease,
    QueueSetup,
};

pub(crate) use kuvo_store::link::PATH as LINK;
const CARD: &str = "run/setup-card.json";
const WELCOME: &str = "run/welcomed.json";
const ATTACHED: &str = "run/app-attached.json";

pub struct SetupRuntime {
    handle: SetupHandle,
    task: JoinHandle<()>,
    activity_task: JoinHandle<()>,
}

#[derive(Clone)]
pub struct SetupHandle {
    pub(crate) inbox: mpsc::Sender<Request>,
    pub(crate) views: watch::Receiver<View>,
    rosters: watch::Receiver<Option<Arc<Roster>>>,
    /// Set while this computer still takes itself for main, but the relay's lease is held by
    /// another computer whose lease has lapsed: that one took main while this one was away and has
    /// stopped since. Give it a chance to hand over what it wrote before claiming.
    pub(crate) main_lapsed_elsewhere: Arc<std::sync::Mutex<Option<Lapsed>>>,
    /// The relay's lease as last read here, naming its holder while that reading is still fresh:
    /// the computer that's main now, on the relay's word rather than this computer's own records.
    /// Cleared when a read fails.
    pub(crate) lease_holder: Arc<std::sync::Mutex<Option<crate::lease::Reading>>>,
    activity: activity::Sender,
    pub(crate) files: Files,
    /// COMPAT(2027-03-11): A machine outside a setup: the released beta.1 Macs that enrolled it can be let go here.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub(crate) legacy: Option<kuvo_peers::devices::Devices>,
    /// What this computer hears of the others, to choose who takes over from a main unlinked.
    pub(crate) peers: Option<kuvo_peers::setup_lists::Reader>,
    /// The same, for the owner itself: set once the peers start, after the setup does.
    pub(crate) heard: Arc<std::sync::OnceLock<kuvo_peers::setup_lists::Reader>>,
    /// What only a computer being removed has comes here before it's taken out.
    pub(crate) files_first: Arc<removal::files_first::FilesFirst>,
    /// The owner's restarts after a panic: a request whose answer was lost then says to try again.
    pub(crate) restarts: kuvo_server::supervised::Restarts,
}

fn personalities_of(view: &View) -> Vec<Value> {
    view.personalities
        .as_ref()
        .ok()
        .and_then(|library| library["personalities"].as_array().cloned())
        .unwrap_or_default()
}

/// The setup's Chief, where this computer is the one to make it: it started the setup, or decided
/// one for a setup from before Chief.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrimaryBot {
    pub id: String,
    pub setup: String,
    /// The setup had finished its getting-started steps before.
    pub ready: bool,
}

/// How the setup stands about its Chief, for one that isn't listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PrimaryDecision {
    /// It has none, or this computer can't say.
    #[default]
    None,
    /// None yet: it gets one once the first run is had.
    AfterWelcome,
    /// The setup's Chief, by its id, wherever it lives.
    Named(String),
}

/// Your personalities as they change (`SetupHandle::personality_changes`).
pub struct PersonalityChanges {
    views: watch::Receiver<View>,
    last: Option<Vec<Value>>,
}

impl PersonalityChanges {
    /// Waits for your personalities to be other than they were; `false` once the setup stops.
    pub async fn changed(&mut self) -> bool {
        while self.views.changed().await.is_ok() {
            let view = self.views.borrow_and_update();
            // An unreadable library is not an empty library, and must not
            // trigger retelling all bots without their custom personalities.
            if view.personalities.is_err() {
                continue;
            }
            let now = Some(personalities_of(&view));
            if now != self.last {
                self.last = now;
                return true;
            }
        }
        false
    }
}

impl SetupHandle {
    /// A rental must not stop while it holds the setup's main lease. Prefer a reachable
    /// ordinary computer (it advertises account support; rental guests deliberately do not).
    pub async fn rental_handover(&self, peers: &kuvo_peers::setup_lists::Reader) -> bool {
        let (mut facts, epoch) = {
            let view = self.views.borrow();
            (view.manage.setup.clone(), view.setup["epoch"].as_u64())
        };
        let Some(facts) = facts.as_mut().filter(|facts| facts.main_here) else { return false; };
        let view = peers.view();
        facts.boxes.retain(|candidate| kuvo_wire::keys::decode_exact::<32>(&candidate.key)
            .is_some_and(|key| !view.away(&key) && view.advertises(&key, "account.plans")));
        let Some(next) = kuvo_peers::manage::next_main(facts, &view, &facts.primary, peers.now()) else { return false; };
        let primary = next.key.clone();
        drop(view);
        self.request(Command::Handover { primary, epoch, submitter: edits::Submitter::Computer, unlink: None })
            .await.is_ok_and(|answer| matches!(answer.status, 200 | 202))
    }

    pub fn with_legacy(mut self, devices: kuvo_peers::devices::Devices) -> Self {
        self.legacy = Some(devices);
        self
    }

    /// The Chief this computer is to make, or made: see `PrimaryBot`.
    pub fn primary_bot(&self) -> Option<PrimaryBot> {
        self.views.borrow().primary_bot.clone()
    }

    pub fn primary_decision(&self) -> PrimaryDecision {
        self.views.borrow().primary_decision.clone()
    }

    pub fn with_peers(mut self, peers: kuvo_peers::setup_lists::Reader) -> Self {
        let _ = self.heard.set(peers.clone());
        self.peers = Some(peers.clone());
        let inbox = self.inbox.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let mut peers = peers;
                let mut supported = std::collections::BTreeMap::new();
                let mut last_main = None;
                loop {
                    let view = peers.view();
                    // The relay event and the updated view reach the setup in
                    // either order. A quiet main can return without a Gone.
                    let main = view.roster.main.map(|key| {
                        let heard = view.announcement(&encode(&key)).and_then(|entry| entry.heard);
                        (key, view.away(&key), heard)
                    });
                    let main_changed = main != last_main;
                    last_main = main;
                    let now: std::collections::BTreeMap<_, _> = view
                        .roster
                        .members
                        .iter()
                        .map(|member| {
                            (
                                member.key,
                                (
                                    view.advertises(&member.key, kuvo_peers::setup_lists::SETUP_PRIMARY_BOT),
                                    view.roster.main == Some(member.key) && view.away(&member.key),
                                ),
                            )
                        })
                        .collect();
                    let changed = now != supported;
                    supported = now;
                    if changed || main_changed {
                        let (reply, _) = tokio::sync::oneshot::channel();
                        if inbox
                            .send(Request {
                                command: Command::PeersHeard { changed, main_changed },
                                reply,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    if peers.changed().await.is_err() {
                        break;
                    }
                }
            });
        }
        self
    }

    /// Unlinking the main computer `key` of a setup with others: it hands its role over first,
    /// to the computer that takes over, and that one unlinks it once it leads (TypeScript
    /// `unlinkMain`). None where `key` isn't the main, or it's the only computer.
    pub(crate) async fn unlink_main(
        &self,
        key: &str,
        request: &Unlink,
        submitter: edits::Submitter,
    ) -> Result<Option<Response>, kuvo_server::Refusal> {
        let refused = |message: &str| Ok(Some(Response { status: 409, value: json!({"message": message}) }));
        let (facts, view) = {
            let view = self.views.borrow();
            (view.manage.setup.clone(), view.setup.clone())
        };
        let Some(facts) = facts.filter(|facts| facts.primary == key && facts.boxes.len() > 1) else {
            return Ok(None);
        };
        if request.requires_local_app() {
            return refused("Change the main computer before preparing its wipe.");
        }
        let now = lease::wall() as kuvo_peers::reach::Millis;
        let next = self.peers.as_ref().and_then(|peers| {
            kuvo_peers::manage::next_main(&facts, &peers.view(), key, now).map(|next| next.key.clone())
        });
        let Some(next) = next else {
            return refused(kuvo_peers::manage::PRIMARY_UNLINK);
        };
        let wipe = request.wipe();
        let mut answer = self
            .request(Command::Handover {
                primary: next.clone(),
                epoch: view["epoch"].as_u64(),
                submitter,
                unlink: Some(wipe),
            })
            .await?;
        if answer.status == 202 {
            let name = |key: &str| {
                view["computers"].as_array().into_iter().flatten()
                    .find(|computer| computer["key"] == key)
                    .and_then(|computer| computer["name"].as_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or("Another computer")
                    .to_owned()
            };
            let done = if wipe { "unlinked and wiped" } else { "unlinked" };
            answer.value["unlinking"] = json!(true);
            answer.value["removal"] = json!({"state": "handing-over", "accessRemoved": false});
            answer.value["message"] =
                json!(format!("{} is becoming the main computer. Then {} is {done}.", name(&next), name(key)));
        }
        Ok(Some(answer))
    }

    /// Somebody looks at the computers: what a removed one said to the relay is asked for, where this
    /// computer left it something there. Heard only later, in the list itself.
    pub fn computers_shown(&self) {
        if self.views.borrow().removals_left {
            let (reply, _) = oneshot::channel();
            let _ = self.inbox.try_send(Request { command: Command::ComputersShown, reply });
        }
    }

    /// Ask the setup owner at the point of a coordinated update decision.
    /// A roster saying that this computer is main can outlive its lease.
    pub async fn may_switch_fleet(&self) -> bool {
        let (reply, decision) = oneshot::channel();
        if self
            .inbox
            .send(Request {
                command: Command::MaySwitchFleet,
                reply,
            })
            .await
            .is_err()
        {
            return false;
        }
        decision.await.is_ok_and(|result| result.is_ok())
    }

    /// COMPAT(2027-03-11): Whether this computer can bring its released machines into its setup now: the main,
    /// writing its setup under its relay lease.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub async fn may_bring_machines(&self) -> bool {
        self.request_command(Command::MayAdd)
            .await
            .is_ok_and(|answer| answer.status == 200)
    }

    /// COMPAT(2027-03-11): Bring a released Mac's own machine into this setup (`installer::brought`), as its signed
    /// released-machine update reaches it: the signed roster and relay it adopts, or why not.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub async fn bring_machine(
        &self,
        destination: &str,
        identity: &str,
        computer: crate::BroughtComputer,
    ) -> Result<crate::installer::brought::Brought, String> {
        let answer = self
            .request_command(Command::BringMachine {
                destination: destination.into(),
                identity: identity.into(),
                computer,
            })
            .await
            .map_err(|error| error.to_string())?;
        match answer.status {
            200 => serde_json::from_value(answer.value).map_err(|error| error.to_string()),
            403 => Ok(crate::installer::brought::Brought::Stays),
            _ => Err(answer.value["message"]
                .as_str()
                .unwrap_or("The machine couldn't be brought along now.")
                .to_owned()),
        }
    }

    /// Settings and setup-wide installations changed. Followers compare the part they use.
    pub async fn changed(&mut self) -> bool {
        self.views.changed().await.is_ok()
    }

    pub fn rosters(&self) -> watch::Receiver<Option<Arc<Roster>>> {
        self.rosters.clone()
    }

    /// The usage service observes exactly the current setup actor's accepted state.
    pub fn usage_setup(&self) -> Option<UsageSetup> {
        self.views.borrow().usage.clone()
    }

    /// What counts on every computer, as the setup accepted it; none outside a setup.
    pub fn choices(&self) -> Option<crate::choices::SetupChoices> {
        self.views.borrow().choices.clone()
    }

    /// Historical computer keys come only from verified setup membership.
    pub fn insight_origins(&self) -> std::collections::BTreeMap<String, String> {
        if self.config_receipt_scope().is_none() {
            return Default::default();
        }
        self.views.borrow().insight_origins.clone()
    }

    /// The current accepted setup position for a local settings change receipt.
    pub fn config_receipt_scope(&self) -> Option<(String, u64)> {
        let view = self.views.borrow();
        let setup = &view.setup;
        let key = setup["you"]["key"].as_str()?;
        if view.local_wipe
            || view.ownership.grants_disabled
            || setup.get("conflict").is_some()
            || !setup["computers"]
                .as_array()?
                .iter()
                .any(|computer| computer["key"] == key)
        {
            return None;
        }
        Some((
            setup["setup"].as_str()?.to_owned(),
            setup["epoch"].as_u64()?,
        ))
    }

    /// Your time zone, with its rules (TZif) where they were given with it; none where you set none.
    pub fn time_zone(&self) -> Option<(String, Option<Vec<u8>>)> {
        self.views.borrow().zone.clone()
    }

    /// Your personalities as the library has them now (each its `id`, `name` and `description`).
    pub fn personalities(&self) -> Option<Vec<Value>> {
        let view = self.views.borrow();
        view.personalities.as_ref().ok().map(|_| personalities_of(&view))
    }

    /// Hears each change to your personalities, made here or anywhere in the setup.
    pub fn personality_changes(&self) -> PersonalityChanges {
        PersonalityChanges { last: self.personalities(), views: self.views.clone() }
    }

    /// This computer's id in its link, where it has one.
    pub fn link_id(&self) -> Option<String> {
        self.views.borrow().link_id.clone()
    }

    /// This computer's own secret, where it has one.
    pub fn own_secret(&self) -> Option<[u8; 32]> {
        self.views.borrow().secret
    }

    /// The lease to ask the rental service about, if its holder was rented.
    pub fn main_lapsed_elsewhere(&self) -> Option<Lapsed> {
        self.main_lapsed_elsewhere.lock().unwrap().clone()
    }

    pub async fn rental_erased(&self, lease: Lapsed) -> Result<(), Error> {
        self.request_command(Command::RentalErased(lease)).await.map(|_| ())
    }

    /// The main computer on the relay's word: the holder of its lease, from a reading still fresh
    /// (none while it's lapsed, the last read failed, or it's too old to say who is main now).
    pub fn lease_holder(&self) -> Option<[u8; 32]> {
        self.lease_holder.lock().unwrap().as_ref()
            .and_then(crate::lease::Reading::holder)
            .and_then(kuvo_wire::keys::decode_exact::<32>)
    }

    /// Whether this computer is the setup's main computer now.
    pub fn main_here(&self) -> bool {
        self.views.borrow().manage.setup.as_ref().is_some_and(|facts| facts.main_here)
    }

    pub fn ownership_state(&self) -> kuvo_peers::ownership::SetupState {
        self.views.borrow().ownership.clone()
    }

    /// What the computers list needs from the setup: its pending wipes, and who keeps the
    /// machines' records.
    pub fn computers_listing(&self) -> kuvo_peers::manage::Listing {
        let (manage, wipe_pending) = {
            let view = self.views.borrow();
            (view.manage.clone(), view.pending_wipes.clone())
        };
        kuvo_peers::manage::Listing {
            wipe_pending,
            manage,
            ssh_connections: crate::saved_over_ssh::saved_connections(&self.files).unwrap_or_default(),
            joining: joining(&self.files),
            files: self.files_first.listing(),
        }
    }

    pub async fn phone_activity(&self) {
        activity::record(&self.activity, activity::Activity::Seen).await;
    }

    pub async fn wait_for_local_wipe(&self) {
        let mut views = self.views.clone();
        if views.wait_for(|view| view.local_wipe).await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

struct SetupLink {
    sender: relay::Sender,
    relay: relay::RelayHandle,
    events: broadcast::Receiver<Arc<relay::RelayEvent>>,
}

#[derive(Clone, PartialEq)]
struct PairedAccess {
    key: Option<[u8; 32]>,
    public: Option<String>,
    disabled: bool,
    permits_pairing: bool,
    aside_main: Option<String>,
    devices: Arc<kuvo_peers::devices::DeviceRoster>,
    grants: HashMap<[u8; 32], Grant>,
}

impl Pairings for SetupHandle {
    fn identity(&self, computer: &str) -> Result<[u8; 32], IdentityRefusal> {
        self.views.borrow().access.identity(computer)
    }

    fn paired(&self, key: &[u8; 32]) -> Option<Grant> {
        self.views.borrow().access.paired(key)
    }
}

impl Pairings for PairedAccess {
    fn identity(&self, computer: &str) -> Result<[u8; 32], IdentityRefusal> {
        if self.public.as_deref() != Some(computer) {
            return Err(IdentityRefusal::WrongComputer);
        }
        if self.disabled {
            return Err(IdentityRefusal::Disabled);
        }
        self.key.ok_or(IdentityRefusal::Unavailable)
    }

    fn paired(&self, key: &[u8; 32]) -> Option<Grant> {
        self.grants.get(key).cloned()
    }
}

/// The accepted usage preferences and the authority position they belong to.
/// Read from the setup actor's view, not by reparsing its on-disk link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageSetup {
    pub id: String,
    pub epoch: u64,
    pub primary: bool,
    pub sequence: u64,
    pub value: Arc<Value>,
    pub notices: Arc<Value>,
}

impl UsageSetup {
    fn accepted(link: &Link) -> Option<Self> {
        let setup = link.setup().ok()?;
        let entry = link
            .value(SharedKind::SetupUsageDisplay)
            .zip(link.shared.get(&SharedKind::SetupUsageDisplay));
        Some(Self {
            id: setup.position.id.clone(),
            epoch: setup.position.epoch,
            primary: setup.role == Role::Primary,
            sequence: entry.map_or(0, |(_, entry)| entry.sequence),
            value: Arc::new(entry.map_or(Value::Null, |(value, _)| value.clone())),
            notices: Arc::new(link.value(SharedKind::SetupUsageNotices).cloned().unwrap_or_default()),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum PersonalityProblem {
    Version(String),
    Unreadable,
}

#[derive(Clone, PartialEq)]
pub(crate) struct View {
    pub setup: Value,
    pub personalities: Result<Value, PersonalityProblem>,
    pub clock: Value,
    zone: Option<(String, Option<Vec<u8>>)>,
    link_id: Option<String>,
    /// This computer's own secret (a Mac's comes from your Keychain, never a file).
    secret: Option<[u8; 32]>,
    work_queue: Option<QueueSetup>,
    marketplace: Option<MarketplaceSetup>,
    vault_catalog: Option<VaultSetup>,
    usage: Option<UsageSetup>,
    choices: Option<crate::choices::SetupChoices>,
    model_stars: Option<Vec<ModelStar>>,
    access: PairedAccess,
    ownership: kuvo_peers::ownership::SetupState,
    local_wipe: bool,
    pending_wipes: Vec<kuvo_protocol::routes::types::GetKuvoComputersStatus200WipePendingItem>,
    removals_left: bool,
    pub(crate) manage: kuvo_peers::manage::ManageFacts,
    rental_places: std::collections::BTreeMap<String, String>,
    insight_origins: std::collections::BTreeMap<String, String>,
    analytics: analytics::Shared,
    analytics_here: analytics::Here,
    queue_use_revision: Option<(String, u64)>,
    subagents_revision: Option<(String, u64)>,
    primary_bot: Option<PrimaryBot>,
    primary_decision: PrimaryDecision,
}

pub(crate) struct Request {
    pub command: Command,
    pub reply: oneshot::Sender<Result<Response, Error>>,
}

/// Identifies the expired grant, including a renewal in the same turn.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Lapsed {
    pub setup: String,
    pub holder: String,
    term: u64,
    expires: u64,
}

pub(crate) enum RentalMail {
    Offer { code: String, name: Option<String> },
    Activation,
}

pub(crate) enum Command {
    /// A step that panics, for the owner's restart to be proven.
    #[cfg(test)]
    Panic,
    MaySwitchFleet,
    RentalErased(Lapsed),
    JoinDesktop(installer::desktop::Action),
    RenewDesktop(Position, oneshot::Sender<(Position, Identity)>),
    JoinChange(Box<installer::desktop::Change>),
    Welcome(bool),
    /// A peer's roster entry or the setup values it reads changed.
    PeersHeard { changed: bool, main_changed: bool },
    /// Somebody looks at the computers.
    ComputersShown,
    /// Files that only a computer being removed had are here, or won't come.
    FilesSettled,
    ComputerViaMain(computer_requests::ComputerRequest, edits::Submitter),
    Analytics {
        set: Option<bool>,
        noted: bool,
        local: analytics::SetupAnalytics,
    },
    /// Your instructions for every session, for all the setup's computers.
    Instructions {
        text: String,
    },
    Subagents { before: Value, after: Value },
    QueueUse { enabled: bool },
    SealRental { peer: [u8; 32], setup: String, mail: RentalMail },
    InstallerCancellation(installer::Cancellation),
    MayAdd,
    BringMachine {
        destination: String,
        identity: String,
        computer: crate::BroughtComputer,
    },
    DeviceChange(device_access::Mutation),
    ModelStar(model_stars::Change),
    ReadEdit(edits::Target, Option<UsageSetup>),
    SubmitEdit(edits::Edit, edits::Submitter),
    EditReceipt(String),
    /// Answered once the main computer has settled this edit.
    AwaitEdit(String),
    /// Takes back an edit the main computer hasn't settled.
    WithdrawEdit(String),
    EditOutbox,
    Attached,
    Personalities(preferences::PersonalityChange),
    QueueNumberLease,
    QueueLabelsSave(work_queue::Save),
    VaultSave {
        setup: String,
        epoch: u64,
        primary: String,
        source: String,
        /// The list's sequence.
        expected: u64,
        value: Value,
    },
    MarketplaceSnapshot(Option<u64>, Value),
    MarketplaceAccept(Value),
    MarketplaceSave {
        expected: Option<u64>,
        value: Value,
    },
    Zone {
        zone: String,
        revision: Option<String>,
    },
    Handover {
        primary: String,
        epoch: Option<u64>,
        submitter: edits::Submitter,
        /// Then the new main unlinks this one, wiping it when true.
        unlink: Option<bool>,
    },
    Usage {
        id: String,
        epoch: u64,
        sequence: u64,
        operation: Option<String>,
        value: Value,
    },
}

#[derive(Clone)]
pub(crate) struct Response {
    pub status: u16,
    pub value: Value,
}

impl Response {
    pub(crate) fn ok(value: Value) -> Self {
        Self { status: 200, value }
    }
}

pub struct PreparedSetup {
    files: Files,
    link: Link,
    identity: Option<Identity>,
    custody: Option<Arc<crate::custody::Current>>,
    kind: ComputerKind,
    name: String,
    lease: lease::Client,
    welcomed: bool,
}

struct Rotation {
    own: Identity,
    relay: relay::Rotation,
    config: relay::Config,
}

struct Owner {
    directory_expected: bool,
    // Members whose first publication preceded the directory, and the
    // Marketplace revision each requested, if any.
    awaiting_directory: HashMap<[u8; 32], Option<u64>>,
    joining: installer::desktop::Desktop,
    handle: SetupHandle,
    files: Files,
    link: Link,
    identity: Option<Identity>,
    custody: Option<Arc<crate::custody::Current>>,
    kind: ComputerKind,
    name: String,
    lease: lease::Client,
    welcomed: bool,
    network: Option<SetupLink>,
    rx: mpsc::Receiver<Request>,
    views: watch::Sender<View>,
    rosters: watch::Sender<Option<Arc<Roster>>>,
    exports: Vec<(Kind, documents::Envelope)>,
    parts: Parts,
    installer_work_parts: HashMap<String, installer::credentials::Parts>,
    manifests: VecDeque<(String, Document)>,
    pending_tips: VecDeque<Document>,
    pending_handover: Option<Handover>,
    unlink_challenge: Option<removal::Challenge>,
    pending_devices: HashMap<String, device_access::Pending>,
    pending_queue_labels: HashMap<String, work_queue::Pending>,
    pending_stars: HashMap<String, model_stars::Pending>,
    waiting_edits: HashMap<String, oneshot::Sender<Result<Response, Error>>>,
    next_stars_offer: Instant,
    forwarding: computer_requests::Forwarding,
    changes: changes::Changes,
    usage: analytics::Heard,
    subagents_dirty: bool,
    forwarded_handover: Option<Handover>,
    next: Option<Instant>,
    next_edits: Option<Instant>,
    edit_retry: edit_delivery::Retry,
    next_reports: Option<Instant>,
    /// The last edit told to the main computer, by its turn (`flush_edits`).
    edits_told: (i64, String),
    next_digest: Instant,
    // The last complete inventory from each sender. Only an exact heartbeat
    // match can replay it through the ordinary document comparison.
    inventories: HashMap<[u8; 32], (String, Vec<crate::document::DigestEntry>)>,
    /// Recent, authenticated reports of our signed documents held by each member.
    member_documents: HashMap<[u8; 32], replication::HeldDocuments>,
    activity: activity::Sender,
    /// The setup reports' revision this computer last sent its Chief report against: one the
    /// main refused as out of date is sent again only once that copy has changed.
    primary_report_base: Option<String>,
    primary_bot_dirty: bool,
    /// When a removal is next told, either way, and how often it has been since anything was heard.
    next_unlink: Instant,
    unlink_tries: u32,
    unlink_back: Option<Instant>,
    /// A computer that's to hear it was removed is there: it's told directly, whatever the relay keeps.
    unlink_heard: bool,
    untold: removal::untold::Asked,
    changed_alone: changed_alone::Asked,
    /// Until when one that was just told so may answer.
    unlink_answers: Option<Instant>,
    looked_at_removals: Option<Instant>,
    looked_for_removal: Option<Instant>,
    /// While the main seems to be from an earlier day.
    handed_back: Option<put_back::HandedBack>,
    /// Which tip a computer that's behind was sent, when last and how often.
    tips_told: HashMap<[u8; 32], replication::ToldTip>,
}

impl Owner {
    fn write_card(&self) -> Result<(), Error> {
        versioned_marker(&self.files, CARD)?;
        let view = &self.views.borrow().setup;
        let own = view["you"]["key"].as_str();
        let self_peer = view["computers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|peer| peer["key"].as_str() == own);
        let primary = view["primary"].as_object().map(|primary| {
            let heard = self
                .link
                .extra
                .get("macSeen")
                .and_then(|seen| seen.get(view["primary"]["key"].as_str().unwrap_or_default()));
            json!({"key": primary["key"], "name": primary["name"], "heard": heard})
        });
        let card = json!({
            "formatVersion": 1, "setup": view["setup"], "epoch": view["epoch"], "role": view["you"]["role"],
            "primary": primary, "self": { "key": own, "name": self_peer.and_then(|p| p["name"].as_str()).or(self.link.name.as_deref()).unwrap_or_default(), "kind": self.kind },
            "app": self.kind == ComputerKind::Mac || self.files.path(ATTACHED).is_file(),
            "computers": view["computers"].as_array().map_or(0, Vec::len), "items": 0,
            "used": self.link.shared_outcomes.values().next().is_some(), "heldBy": [],
            "macs": if view["you"]["role"] == "member" { primary.into_iter().map(|p| json!({"key": p["key"], "name": p["name"]})).collect::<Vec<_>>() } else { vec![] },
        });
        if self.files.read::<Value>(CARD)?.as_ref() != Some(&card) {
            self.files.write(CARD, &card)?;
        }
        Ok(())
    }

    fn roster(&self) -> Result<Membership, Error> {
        self.link.member_list()
    }

    fn own(&self) -> Result<&Identity, Error> {
        self.identity.as_ref().ok_or(Error::Conflict)
    }

    fn can_write(&self) -> Result<(), Error> {
        writable(&self.link, self.own()?, &self.lease)
    }

    /// Whether `next` is something this computer signs as the main one of several, which counts
    /// only under its lease.
    fn signs_as_main(&self, next: &Link) -> bool {
        let (Ok(setup), Ok(after), Ok(roster)) = (self.link.setup(), next.setup(), self.link.member_list()) else { return false };
        let signed = |link: &Link| link.shared.iter().map(|(kind, entry)| (*kind, entry.sequence)).collect::<HashMap<_, _>>();
        setup.role == Role::Primary && after.role == Role::Primary && setup.position == after.position
            && roster.boxes.len() > 1
            && !installer_pending(&self.link)
            && !["macRotation", "setupMerge", "localWipe"].iter().any(|field| self.link.extra.get(*field).is_some_and(|value| !value.is_null()))
            && signed(&self.link) != signed(next)
    }

    async fn commit(&mut self, next: Link) -> Result<(), Error> {
        self.commit_link(next, None).await
    }

    async fn commit_link(
        &mut self,
        mut next: Link,
        rotation: Option<Box<Rotation>>,
    ) -> Result<(), Error> {
        let identity = rotation.as_ref().map(|next| &next.own).or(self.identity.as_ref());
        next.format_version = 1;
        next.keep_recent_outcomes();
        let membership_changed = self
            .link
            .shared
            .get(&SharedKind::MembershipAndAccess)
            .map(|entry| entry.sequence)
            != next
                .shared
                .get(&SharedKind::MembershipAndAccess)
                .map(|entry| entry.sequence);
        let position_changed = self.link.setup().ok().map(|setup| &setup.position)
            != next.setup().ok().map(|setup| &setup.position);
        if (membership_changed || position_changed)
            && let (Ok(roster), Some(own)) = (next.member_list(), identity)
        {
            project_membership(&mut next, &roster, own)?;
            let computers: Vec<_> = roster.boxes.iter().map(|peer| peer.key.as_str()).collect();
            changes::keep_only(&mut next, &computers);
        }
        if let Some(taking) = &self.changes.taking {
            changes::note(&mut next, taking);
        }
        if let Some(own) = identity {
            remember_link_key(&mut next, own, self.kind);
        }
        let names_changed = self
            .link
            .shared
            .get(&SharedKind::SetupNames)
            .map(|entry| entry.sequence)
            != next
                .shared
                .get(&SharedKind::SetupNames)
                .map(|entry| entry.sequence);
        let files = self.files.clone();
        let zone_changed = self
            .link
            .shared
            .get(&SharedKind::SetupTimeZone)
            .map(|entry| &entry.value)
            != next
                .shared
                .get(&SharedKind::SetupTimeZone)
                .map(|entry| &entry.value);
        let reports_changed = self.link.shared.get(&SharedKind::SetupPrimaryBotReports).map(|entry| entry.sequence)
            != next.shared.get(&SharedKind::SetupPrimaryBotReports).map(|entry| entry.sequence);
        let subagents_changed = position_changed || self.link.value(SharedKind::SetupSubagents) != next.value(SharedKind::SetupSubagents);
        let needs_subagents_mirror = subagents_changed || self.subagents_dirty;
        let instructions_changed = self.link.value(SharedKind::SetupInstructions) != next.value(SharedKind::SetupInstructions);
        let queue_use_changed = position_changed || self.link.value(SharedKind::SetupQueueUse) != next.value(SharedKind::SetupQueueUse);
        let kind = self.kind;
        let last_device_gone = membership_changed
            && self
                .link
                .member_list()
                .is_ok_and(|roster| roster.devices().next().is_some())
            && next
                .member_list()
                .is_ok_and(|roster| roster.devices().next().is_none());
        let before = self.link.clone();
        let leads = if self.signs_as_main(&next) { self.lease.current().zip(Some(self.own()?.public.clone())) } else { None };
        let (written, subagents_dirty) = tokio::task::spawn_blocking(move || {
            // (Asked at the last moment: the computer may have slept since the change began.)
            if leads.is_some_and(|(lease, own)| lease.holder() != Some(own.as_str())) {
                return Err(Error::Fenced);
            }
            update_link(&files, &before, &mut next, kind)?;
            if position_changed && let Err(error) = subagents::prepare_scope(&files, &next) {
                eprintln!("keeping local subagents: {error}");
            }
            if zone_changed
                && let Err(error) = preferences::zone(&files, &next).and_then(|zone| {
                    zone.as_ref()
                        .map_or(Ok(()), |zone| preferences::apply_zone(&files, zone))
                })
            {
                eprintln!("applying accepted time zone: {error}");
            }
            let subagents_dirty = if needs_subagents_mirror {
                match subagents::mirror(&files, &next) {
                    Ok(()) => false,
                    Err(error) => {
                        eprintln!("keeping your subagents: {error}");
                        true
                    }
                }
            } else { false };
            if instructions_changed {
                instructions::mirror(&files, &next);
            }
            if queue_use_changed
                && let Err(error) = queue_use::mirror(&files, &next)
            {
                eprintln!("keeping the setup's Work Queue preference: {error}");
            }
            Ok::<_, Error>((next, subagents_dirty))
        })
        .await
        .map_err(|_| Error::Invalid("setup write task"))??;
        let relay_membership_changed = self.link.member_list().ok().map(|roster| {
            roster
                .boxes
                .into_iter()
                .map(|peer| (peer.key, peer.sign))
                .collect::<std::collections::BTreeMap<_, _>>()
        }) != written.member_list().ok().map(|roster| {
            roster
                .boxes
                .into_iter()
                .map(|peer| (peer.key, peer.sign))
                .collect::<std::collections::BTreeMap<_, _>>()
        });
        // A restored relay may be waiting for this member to take over.
        // Recheck as soon as the missing library arrives, even during backoff.
        if self.lease.offer_waits_for_skills()
            && written.marketplace_reported() > self.link.marketplace_reported()
            && written.marketplace_reported() >= written.marketplace_head()
        {
            self.next = Some(Instant::now());
        }
        self.link = written;
        self.changes.taking = None;
        self.usage.note_off(&self.link);
        // The atomic link write selected the complete identity. Finish
        // publishing it even if the relay task itself has stopped. In
        // that case the caller must not claim a code.
        let installed = if let Some(rotation) = rotation {
            let Rotation { own, relay, config } = *rotation;
            self.identity = Some(own);
            self.changed_setup();
            relay.install(config).await.map_err(|_| Error::SetupUnavailable)
        } else {
            Ok(())
        };
        if position_changed
            && let (Some(client), Some(own), Ok(setup)) = (&self.custody, &self.identity, self.link.setup())
        {
            client.select(&setup.position.id, own);
        }
        self.subagents_dirty = subagents_dirty;
        if position_changed || relay_membership_changed || subagents_dirty {
            self.next = Some(Instant::now());
            self.next_reports = Some(Instant::now());
        }
        if position_changed || relay_membership_changed {
            self.wake_edits();
        }
        if last_device_gone {
            activity::record(&self.activity, activity::Activity::Forget).await;
        }
        if position_changed || membership_changed || names_changed {
            self.rosters
                .send_replace(peer_roster(&self.link, self.identity.as_ref()).map(Arc::new));
        }
        // (Chief: a new main or computer decides or reports again; a member whose report was
        // refused as out of date sends it again on the newer copy.)
        if position_changed || membership_changed || reports_changed {
            // A new report needs a decision, without advancing the relay lease deadline.
            self.primary_bot_dirty = true;
            self.next_reports = Some(Instant::now());
        }
        if let (Some(network), Some(own), Ok(roster)) =
            (&self.network, &self.identity, self.roster())
        {
            let grants = if self.link.devices_disabled {
                HashMap::new()
            } else {
                self.link
                    .grants(&roster, &own.public)
                    .into_iter()
                    .map(|(key, grant)| (key, grant.id))
                    .collect()
            };
            let _ = network
                .sender
                .trust_applied(grants, removal::untold::hosts(&self.link, &roster, &own.public))
                .await;
        }
        self.refresh();
        if let Err(error) = self.write_card() {
            eprintln!("setup card: {error}");
        }
        installed
    }

    fn changed_setup(&mut self) {
        self.awaiting_directory.clear();
        self.lease.forget_setup();
        *self.handle.lease_holder.lock().unwrap() = None;
        *self.handle.main_lapsed_elsewhere.lock().unwrap() = None;
        self.exports.clear();
        self.parts = Parts::default();
        self.manifests.clear();
        self.pending_tips.clear();
        self.inventories.clear();
        self.member_documents.clear();
        self.primary_report_base = None;
    }

    async fn renew_desktop(&mut self, origin: &Position) -> Result<(), Error> {
        if installer::desktop::returning(&self.link) {
            if &self.link.setup()?.position != origin {
                return Err(Error::Conflict);
            }
        } else {
            let network = self.network.as_ref().ok_or(Error::SetupUnavailable)?;
            let rotation = network.sender.reserve_rotation().map_err(|_| Error::SetupUnavailable)?;
            let (next, own) = installer::desktop::renewed(&self.files, &self.link, self.kind, origin).await?;
            let url = next.relay.as_deref().ok_or(Error::Conflict)?;
            let config = relay_config(&next, &own, url, self.kind)?;
            let renewal = Rotation { own, relay: rotation, config };
            let _held = kuvo_store::locks::try_file_lock(
                &self.files.path("run").join(kuvo_store::locks::HELD_EDITS),
            ).map_err(|_| Error::Conflict)?;
            let held = crate::held_edits::prepare(&self.files.path("run/bots-held"),
                self.identity.as_ref().map(|identity| &identity.secret), &renewal.own.secret)
                .map_err(|_| installer::desktop::unmovable())?;
            self.commit_link(next, Some(Box::new(renewal))).await?;
            if let Err(error) = crate::held_edits::finish(held) {
                eprintln!("Kept both seals for held bot edits: {error}");
            }
        }
        let path = self.files.path(LINK);
        kuvo_store::files::seal_state(&path).map_err(|source| Error::File { action: "save", path, source })?;
        if self.kind == ComputerKind::Mac {
            // Compact the selected Keychain entry. A restart repeats
            // this read if the helper went away after our commit.
            let mut selected = self.link.clone();
            mac_host::read(&self.files, &self.name, self.link.relay.clone()).await?
                .ok_or(Error::Conflict)?.apply(&mut selected);
            if selected.key != self.link.key || selected.sign != self.link.sign || selected.secret != self.link.secret {
                return Err(Error::Conflict);
            }
        }
        Ok(())
    }

    async fn request(&mut self, request: Request) {
        let _step = kuvo_telemetry::steps::step("kuvo_setup::actor::request");
        let Request { command, reply } = request;
        if let Command::Handover {
            primary,
            epoch,
            submitter,
            unlink,
        } = command
        {
            self.begin_handover(primary, epoch, submitter, unlink, HandoverReply::Local(reply))
                .await;
            return;
        }
        if let Command::DeviceChange(mutation) = command {
            self.ask_device_change(mutation, reply).await;
            return;
        }
        if let Command::ModelStar(change) = command {
            self.ask_model_star(change, reply).await;
            return;
        }
        if let Command::AwaitEdit(operation) = command {
            self.await_edit(operation, reply);
            return;
        }
        if let Command::Analytics { set, noted, local } = command {
            self.analytics(set, noted, local, reply).await;
            return;
        }
        if let Command::Subagents { before, after } = command {
            self.change_subagents(before, after, None, reply).await;
            return;
        }
        if let Command::Instructions { text } = command {
            self.instructions(text, None, reply).await;
            return;
        }
        if let Command::QueueUse { enabled } = command {
            self.queue_use(enabled, None, reply).await;
            return;
        }
        if let Command::ComputerViaMain(request, by) = command {
            if let Err(error) = self.begin_computer_request(request, by, reply).await {
                eprintln!("sending installer request: {error}");
            }
            return;
        }
        if let Command::QueueLabelsSave(change) = command {
            self.ask_queue_labels(change, reply).await;
            return;
        }
        let result = self.execute(command).await;
        let _ = reply.send(result);
    }

    async fn execute(&mut self, command: Command) -> Result<Response, Error> {
        match command {
            #[cfg(test)]
            Command::Panic => panic!("a test's broken step"),
            Command::MaySwitchFleet => {
                self.can_write()?;
                Ok(Response::ok(Value::Null))
            }
            Command::JoinDesktop(action) => {
                self.joining.act(action, &self.handle, &self.link, &self.name).map(Response::ok)
            }
            Command::RenewDesktop(origin, reply) => {
                self.renew_desktop(&origin).await?;
                let _ = reply.send((self.link.setup()?.position.clone(), Identity::read(&self.link)?));
                Ok(Response::ok(json!({})))
            }
            Command::JoinChange(change) => {
                let mut next = self.link.clone();
                change.apply(&self.files, &mut next, self.kind)?;
                let moving = self.link.setup()?.position.id != next.setup()?.position.id;
                self.commit(next).await?;
                if moving {
                    self.changed_setup();
                    self.refresh();
                }
                Ok(Response::ok(json!({})))
            }
            Command::RentalErased(lease) => {
                self.rental_erased(lease).await?;
                Ok(Response::ok(json!({})))
            }
            Command::SealRental { peer, setup, mail } => {
                if self.link.setup()?.position.id != setup { return Err(Error::Conflict); }
                let identity = self.own()?;
                let body = match mail {
                    RentalMail::Offer { code, name } => {
                        let mut offer = json!({"code":code,"setup":setup});
                        if let Some(name) = name { offer["name"] = name.into(); }
                        offer
                    }
                    RentalMail::Activation => {
                        let key = encode(&peer);
                        if self.provisional(&key) || !self.roster()?.boxes.iter().any(|member| member.key == key) {
                            return Err(Error::Conflict);
                        }
                        json!({"activated":true,"setup":setup})
                    }
                };
                let envelope = kuvo_wire::mail::Envelope(body.as_object().cloned().ok_or(Error::Conflict)?);
                let sealed = envelope.seal(&identity.key, &peer).map_err(|_| Error::Invalid("rental mail encryption"))?;
                Ok(Response::ok(json!({"from":identity.public,"sealed":encode(&sealed)})))
            }
            Command::InstallerCancellation(receipt) => self.cancel_installer(receipt).await,
            Command::MayAdd => self.add_admission(),
            Command::BringMachine {
                destination,
                identity,
                computer,
            } => self.bring_machine(&destination, &identity, computer).await,
            Command::ReadEdit(target, based) => {
                if let Some(based) = based {
                    if UsageSetup::accepted(&self.link).is_none_or(|accepted| {
                        (accepted.id.as_str(), accepted.epoch, accepted.sequence) != (based.id.as_str(), based.epoch, based.sequence)
                    }) {
                        return Ok(Response {
                            status: 409,
                            value: json!({"message": "Usage preferences changed. Read the usage card and try again."}),
                        });
                    }
                    if based.primary {
                        self.seed_ring_pin_preferences().await?;
                    }
                }
                let setup = self.link.setup()?;
                let stale = setup.role == Role::Member && !self.lease.holds(&self.link);
                Ok(Response::ok(edits::view(
                    &self.files,
                    &self.link,
                    target,
                    stale,
                )?))
            }
            Command::SubmitEdit(edit, submitter) => {
                if !submitter.current(&self.link) {
                    return Ok(Response {
                        status: 403,
                        value: json!({"message": "Open this from a paired Kuvo client."}),
                    });
                }
                let mut outgoing = edits::Outgoing::stage(
                    &self.files,
                    &self.link,
                    &self.own()?.public,
                    edit,
                    submitter,
                )?;
                self.deliver_edit(&mut outgoing).await?;
                Ok(outgoing.answer())
            }
            Command::EditReceipt(operation) => {
                let setup = &self.link.setup()?.position;
                let record = edits::read_outgoing(&self.files, &operation)?
                    .filter(|record| record.setup == setup.id);
                match record {
                    Some(record) => Ok(Response::ok(
                        json!({"receipt": record.receipt, "recovery": record.recovery}),
                    )),
                    None => Ok(Response {
                        status: 404,
                        value: json!({"message": "There is no such edit on this computer."}),
                    }),
                }
            }
            Command::WithdrawEdit(operation) => Ok(edits::withdraw(&self.files, &operation)?
                .map_or_else(|| Response::ok(json!({"withdrawn": true})), |settled| settled.answer())),
            Command::EditOutbox => {
                let setup = &self.link.setup()?.position;
                let entries: Vec<_> = edits::rows(&self.files)?.into_iter()
                    .filter(|row| row.setup == setup.id && (row.queued_edit.is_some() || !row.recovery.is_empty()))
                    .map(|row| json!({"ref": row.reference, "owner": row.owner, "receipt": row.receipt})).collect();
                Ok(Response::ok(json!({"entries": entries})))
            }
            Command::Welcome(value) => {
                if value != self.welcomed {
                    if value {
                        self.files
                            .write(WELCOME, &json!({"formatVersion": 1, "at": lease::wall()}))?;
                    } else {
                        self.files.remove(WELCOME)?;
                    }
                    self.welcomed = value;
                    self.refresh();
                    if let Err(error) = self.primary_bot_work().await {
                        eprintln!("sharing the setup's welcome: {error}");
                    }
                }
                Ok(Response::ok(json!({"welcomed": value})))
            }
            Command::Attached => {
                if !self.files.path(ATTACHED).exists() {
                    self.files.write(ATTACHED, &json!({"at": lease::wall()}))?;
                    self.write_card()?;
                }
                Ok(Response::ok(json!({})))
            }
            Command::Personalities(change) => {
                let before = preferences::library(&self.files, &self.link)?;
                let managed = self.link.setup().is_ok();
                let exchange = matches!(change, preferences::PersonalityChange::Exchange(_));
                let (after, response) = before.change(change, managed);
                if response.status != 200 {
                    return Ok(response);
                }
                if !managed {
                    preferences::keep_local_library(&self.files, &after)?;
                    self.refresh();
                    return Ok(response);
                }
                let receipt = self
                    .save(SharedKind::SetupPersonalities, after.shared(), None, None)
                    .await?;
                if exchange {
                    // COMPAT(2027-03-11): As the released Mac's command answered: the library, and its save apart.
                    // Goes once no supported upgrade, repair or rollback can reach this older installation.
                    let mut value = response.value;
                    value["operation"] = json!(receipt.operation);
                    value["save"] = json!(receipt);
                    return Ok(Response::ok(value));
                }
                Ok(Response::ok(with_receipt(response.value, receipt)))
            }
            Command::Zone { zone, revision } => {
                let page = preferences::clock(&self.files, &self.link, &self.name)?;
                let row = &page["groups"][0]["rows"][0];
                if revision
                    .as_ref()
                    .is_some_and(|revision| row["revision"].as_str() != Some(revision))
                {
                    return Ok(Response {
                        status: 409,
                        value: json!({"message": "It changed since you read it.", "page": page}),
                    });
                }
                if !row["choices"]
                    .as_array()
                    .is_some_and(|choices| choices.iter().any(|choice| choice["id"] == zone))
                {
                    return Ok(Response {
                        status: 400,
                        value: json!({"message": "Pick one of its choices."}),
                    });
                }
                let before = preferences::zone(&self.files, &self.link)?;
                if zone == "own-clock"
                    || before
                        .as_ref()
                        .is_some_and(|before| before.zone == zone && !before.carried)
                {
                    return Ok(Response::ok(page));
                }
                if self
                    .link
                    .setup()
                    .is_ok_and(|setup| setup.role == Role::Member)
                {
                    return Ok(Response {
                        status: 409,
                        value: json!({"message": "Change your setup's time zone on its main computer."}),
                    });
                }
                let choice = preferences::Zone::choose(&zone, before.as_ref())?;
                if self.link.setup.is_none() {
                    preferences::keep_local_zone(&self.files, &choice)?;
                    preferences::apply_zone(&self.files, &choice)?;
                    self.refresh();
                    return Ok(Response::ok(preferences::clock(
                        &self.files,
                        &self.link,
                        &self.name,
                    )?));
                }
                let receipt = self
                    .save(SharedKind::SetupTimeZone, json!(choice), None, None)
                    .await?;
                Ok(Response::ok(with_receipt(
                    preferences::clock(&self.files, &self.link, &self.name)?,
                    receipt,
                )))
            }
            Command::Usage {
                id,
                epoch,
                sequence,
                operation,
                value,
            } => {
                let setup = self.link.setup()?;
                if setup.position.id != id || setup.position.epoch != epoch {
                    return Err(Error::Conflict);
                }
                if value.get("units").and_then(Value::as_object).is_none()
                    || value.get("imported").and_then(Value::as_bool).is_none()
                {
                    return Err(Error::Invalid("usage display settings"));
                }
                let receipt = self
                    .save(
                        SharedKind::SetupUsageDisplay,
                        value,
                        Some(sequence),
                        operation,
                    )
                    .await?;
                Ok(Response::ok(json!(receipt)))
            }
            Command::QueueNumberLease => Ok(Response::ok(json!(self.work_queue_number_lease()))),
            Command::VaultSave { setup, epoch, primary, source, expected, value } => {
                let position = &self.link.setup()?.position;
                if position.id != setup || position.epoch != epoch || position.primary != primary
                    || !self.link.member_list()?.boxes.iter().any(|peer| peer.key == source) {
                    return Err(Error::Conflict);
                }
                if self.link.shared.get(&SharedKind::VaultList).map_or(0, |entry| entry.sequence) != expected {
                    return Err(Error::Conflict);
                }
                let receipt = self.save(SharedKind::VaultList, value, Some(expected), None).await?;
                Ok(Response::ok(json!(receipt)))
            }
            Command::MarketplaceSnapshot(after, known) => self.marketplace_snapshot(after, &known),
            Command::MarketplaceAccept(snapshot) => self.accept_marketplace_snapshot(snapshot).await,
            Command::MarketplaceSave { expected, value } => {
                self.save_marketplace_installations(expected, value).await
            }
            Command::FilesSettled => {
                self.unlink_previous_main().await?;
                Ok(Response::ok(json!({})))
            }
            Command::ComputersShown => {
                self.look_at_removals().await?;
                Ok(Response::ok(json!({})))
            }
            Command::PeersHeard { changed, main_changed } => {
                if main_changed {
                    self.main_view_changed();
                }
                if changed {
                    if let Err(error) = self.peers_changed().await {
                        eprintln!("Sharing the setup document inventory: {error}");
                    }
                    self.next_reports = Some(Instant::now());
                    self.primary_bot_tick().await;
                }
                Ok(Response::ok(json!({})))
            }
            Command::Handover { .. }
            | Command::DeviceChange(_)
            | Command::QueueLabelsSave(_)
            | Command::ModelStar(_)
            | Command::ComputerViaMain(..)
            | Command::AwaitEdit(_)
            | Command::Analytics { .. }
            | Command::Instructions { .. }
            | Command::Subagents { .. }
            | Command::QueueUse { .. } => {
                unreachable!("this request can wait on relay mail")
            }
        }
    }

    async fn save(
        &mut self,
        kind: SharedKind,
        value: Value,
        expected: Option<u64>,
        operation: Option<String>,
    ) -> Result<crate::Receipt, Error> {
        if let Some(operation) = operation.as_deref()
            && let Some(receipt) =
                self.link
                    .retry(self.own()?, kind, operation, expected, &value)?
        {
            return Ok(receipt);
        }
        self.can_write()?;
        let mut next = self.link.clone();
        let receipt = next.put(self.own()?, kind, value, expected, operation)?;
        if kind == SharedKind::VaultList && vault_catalog::later(&next) <= vault_catalog::number(&next.shared[&kind].value["at"]) {
            next.extra.shift_remove(vault_catalog::LATER);
        }
        self.commit(next).await?;
        if let Err(error) = self.publish(false).await {
            eprintln!("publishing saved setup values: {error}");
            kuvo_telemetry::classify::failed(kuvo_telemetry::catalog::Operation::SetupPublish, kuvo_telemetry::catalog::Code::Other);
        }
        Ok(receipt)
    }
}

fn with_receipt(mut value: Value, receipt: crate::Receipt) -> Value {
    if let Some(fields) = value.as_object_mut() {
        fields.extend(object(json!(receipt)));
    }
    value
}

#[cfg(test)]
#[path = "actor/names_tests.rs"]
mod names_tests;
#[cfg(test)]
#[path = "actor/devices_tests.rs"]
mod devices_tests;

#[cfg(test)]
#[path = "actor/supervision_tests.rs"]
mod supervision_tests;

/// COMPAT(2027-03-11): The released machines this box is waiting on to finish updating (`run/released-machines.json`,
/// the update worker's record), as the computers list carries them.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
fn joining(
    files: &Files,
) -> Vec<(String, kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemJoining)> {
    use kuvo_protocol::routes::types::{
        GetKuvoComputersStatus200ComputersItemJoining as Joining,
        GetKuvoComputersStatus200ComputersItemJoiningReason as Reason,
        GetKuvoComputersStatus200ComputersItemJoiningState as State,
    };
    let Ok(Some(record)) = files.read::<serde_json::Map<String, Value>>("run/released-machines.json") else {
        return Vec::new();
    };
    record
        .into_iter()
        .filter(|(_, waits)| waits["state"] == "waiting")
        .map(|(id, waits)| {
            let reason = if waits["code"] == "busy" { Reason::Busy } else { Reason::Failed };
            let since = waits["since"].as_i64().unwrap_or_default();
            let tries = waits["tries"].as_i64().map(Into::into);
            let next = waits["next"].as_i64().map(Into::into);
            (id, Joining { reason, since: since.into(), state: State::Waiting, tries, next })
        })
        .collect()
}

/// Before this computer leaves the setup it leads alone for another: what's kept of it.
pub(crate) fn leave_alone(link: &mut Link) {
    vault_catalog::note_led(link);
    removal::left::forget(link);
}

/// The computer whose removal only this one can still tell it.
pub(crate) fn removal_untold(link: &Link) -> Option<String> {
    removal::left::untold(link)
}
