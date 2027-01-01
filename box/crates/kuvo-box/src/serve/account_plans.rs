//! Account calls belong to one computer in the setup. Only the resident keeps the bearer;
//! app replies contain no bearer credentials. Account ownership changes over encrypted peer mail.
//! The shared live service policy decides whether this computer can use Kuvo Account.
use std::{
    collections::{BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use http::StatusCode;
use kuvo_peers::{
    directory::ComputerKey,
    relay::{RelayEvent, RelayHandle},
    setup_lists::Reader,
};
use kuvo_protocol::{
    RouteSpec,
    routes::{types::{GetKuvoComputersStatus200ComputersItemSandbox as Rental, GetKuvoComputersStatus200ComputersItemSandboxState as RentalState}, *},
};
use kuvo_server::{Access, Registry, Reply, RouteReply};
use kuvo_wire::{keys::encode, mail::Envelope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::rental_places::{Enrolled, Handover};

pub(super) mod export_peer;

pub const FEATURE: &str = "account.plans";

/// Values the account service may add later, as a newer plan id or sandbox state, reach this box
/// as left out or neutral instead of refusing the whole answer (the service's `account/README.md`
/// says so too). A plan holding a value this box doesn't know (its id or currency) is left out of
/// Plans. A sandbox in a state it doesn't know shows as `starting` ("Getting ready" in the app),
/// the one state that says it isn't usable as it is yet without claiming a fault; a pending plan
/// or billing it doesn't know as none. A subscription is never left out: the main computer would
/// forget a rented computer still paid for. So any other new value in one (its kind, billing or
/// plan) still refuses the list, and the rented computers already known stay as they were. A
/// missing field or another type refuses the whole answer too: that's a broken service, and a
/// shorter list would look true.
const LENIENT: &[kuvo_protocol::Lenient] = {
    use kuvo_protocol::Lenient;
    const SANDBOX: &[(&str, Option<&str>)] = &[
        (".sandbox.state", Some("starting")),
        (".sandbox.pendingPlan", None),
        (".sandbox.pendingBilling", None),
        (".sandboxes[].state", Some("starting")),
        (".sandboxes[].pendingPlan", None),
        (".sandboxes[].pendingBilling", None),
        (".changes.starter", Some("sold_out")),
        (".changes.pro", Some("sold_out")),
        (".changes.max", Some("sold_out")),
    ];
    &[
        Lenient { route: "GET kuvo/account/availability", left_out: &[".plans"], neutral: &[] },
        Lenient {
            route: "GET kuvo/account/subscriptions",
            left_out: &[],
            neutral: &[
                (".subscriptions[].sandbox.state", Some("starting")),
                (".subscriptions[].sandbox.pendingPlan", None),
                (".subscriptions[].sandbox.pendingBilling", None),
                (".subscriptions[].sandboxes[].state", Some("starting")),
                (".subscriptions[].sandboxes[].pendingPlan", None),
                (".subscriptions[].sandboxes[].pendingBilling", None),
                (".subscriptions[].changes.starter", Some("sold_out")),
                (".subscriptions[].changes.pro", Some("sold_out")),
                (".subscriptions[].changes.max", Some("sold_out")),
            ],
        },
        // (A spot in a state it doesn't know isn't one to count on. Its checkout goes on.)
        Lenient { route: "POST kuvo/account/holds", left_out: &[], neutral: &[(".reservation.state", Some("ended"))] },
        Lenient { route: "GET kuvo/account/holds/:id", left_out: &[], neutral: &[(".reservation.state", Some("ended"))] },
        Lenient { route: "POST kuvo/account/subscriptions/:id/change", left_out: &[], neutral: SANDBOX },
        Lenient { route: "POST kuvo/account/subscriptions/:id/cancel", left_out: &[], neutral: SANDBOX },
        Lenient { route: "POST kuvo/account/subscriptions/:id/sandboxes/:sandbox/cancel", left_out: &[], neutral: SANDBOX },
    ]
};

pub(super) fn is_rental(home: &Path) -> bool {
    kuvo_setup::leaving::rented(home)
}
const LIST: &str = "kuvo/account/subscriptions";
const ME: &str = "kuvo/account/me";
const REVISION: &str = "kuvo-plan-revision";
const OUT: &str = "-";

fn session_interval() -> Duration {
    #[cfg(debug_assertions)]
    if let Ok(speed) = std::env::var("KUVO_TEST_ACCOUNT_SPEED") {
        return Duration::from_secs(300) / speed.parse::<u32>().unwrap_or(1).clamp(1, 120);
    }
    Duration::from_secs(300)
}

const TIMEOUT: Duration = Duration::from_secs(15);
/// The Kuvo Account service a release box talks to.
const LIVE_ENDPOINT: &str = "https://api.kuvo.run";

/// Only a scratch home can substitute a loopback service for the account service.
fn endpoint(
    live: bool,
    test_url: Option<String>,
    scratch: impl FnOnce() -> std::io::Result<bool>,
) -> std::io::Result<Option<reqwest::Url>> {
    if live {
        return Ok(Some(reqwest::Url::parse(LIVE_ENDPOINT).map_err(std::io::Error::other)?));
    }
    let Some(url) = test_url else { return Ok(None) };
    if !scratch()? {
        return Ok(None);
    }
    Ok(reqwest::Url::parse(&url)
        .ok()
        .filter(|url| url.scheme() == "http" && url.host_str() == Some("127.0.0.1")))
}

#[derive(Clone, Serialize, Deserialize)]
struct Call {
    method: String,
    path: String,
    body: Option<Value>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Answer {
    status: u16,
    value: Value,
}

impl Answer {
    fn error(status: u16, reason: &str, message: &str) -> Self {
        Self {
            status,
            value: json!({"reason":reason, "message":message}),
        }
    }
    fn unavailable() -> Self {
        Self::error(
            503,
            "account_unavailable",
            "Kuvo Account isn’t available right now.",
        )
    }
    fn signed_out() -> Self {
        Self::error(401, "signed_out", "Sign in to Kuvo Account first.")
    }
    fn me_signed_out() -> Self {
        Self {
            status: 200,
            value: json!({"account":null,"sessionId":null}),
        }
    }
    fn reply(self) -> Reply {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY);
        if status == StatusCode::NO_CONTENT {
            Reply::bytes(status, "application/json", "")
        } else {
            Reply::json(status, self.value)
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Session {
    token: String,
    #[serde(rename = "sessionId")]
    session_id: String,
    #[serde(default)]
    recovered: bool,
}

// A check belongs to this list and this account. A page read alone cannot
// certify a session, and a session alone cannot certify a different list.
struct ServicePlans {
    revision: String,
    value: Value,
    account: Option<String>,
    checked_at: Option<Instant>,
}

enum Lookup<'a> {
    // No list means the checked account and revision matched the cached list.
    Service { account: Option<&'a str>, revision: String, list: Option<&'a Value> },
    Peer {
        holder: ComputerKey,
        route: PlanRoute,
        revision: u64,
        call: &'a Call,
        answer: &'a Answer,
        rows: bool,
    },
}

// Reuse the enrollment tick. A different main or lapsed grant gets
// its first attempt immediately, even during a long outage.
#[derive(Default)]
struct MainRetry<K = Option<u64>> {
    key: K,
    pause: Duration,
    next: Option<Instant>,
}

impl<K: Default + Eq> MainRetry<K> {
    fn waiting(&mut self, key: K, now: Instant) -> bool {
        if self.key != key { *self = Self { key, ..Self::default() }; }
        self.next.is_some_and(|next| now < next)
    }

    fn failed(&mut self, now: Instant) {
        self.again(now, 10, 300);
    }

    fn asked_to_wake(&mut self, now: Instant) {
        self.again(now, 120, 1800);
    }

    fn again(&mut self, now: Instant, first: u64, longest: u64) {
        self.pause = (self.pause * 2).clamp(Duration::from_secs(first), Duration::from_secs(longest));
        self.next = Some(now + self.pause);
    }
}

#[derive(Default)]
struct RentalCache {
    scope: Option<String>,
    loaded: bool,
    known: KnownAccount,
    // One complete answer, only in memory at the credential holder.
    answer: Option<ServicePlans>,
    checkout: Option<Instant>,
    // Ended and no longer exportable. Only the provider can confirm removal.
    removing: BTreeSet<String>,
    refresh: bool,
    legacy: bool,
    // Reuse the routing hint between account calls, never across setup changes.
    holder: Option<(Instant, Option<ComputerKey>)>,
    fetching: bool,
    // Throttle attempts against older peers. Never vouches for the result.
    legacy_attempt: Option<Instant>,
    revision: u64,
}

impl RentalCache {
    fn preparing(&self) -> bool {
        // After export the provider deliberately waits up to a week. The
        // regular session revision will tell us when removal is accepted.
        self.known.rows.iter().flatten().any(|r| r.state == RentalState::Starting)
    }
}

// A change of potential holders (including recovery on a beta) requires a
// new lookup. A different digest from the same holder does not.
#[derive(Clone, PartialEq)]
struct PlanRoute {
    scope: Option<String>,
    owner: Option<ComputerKey>,
    away: bool,
    connected: bool,
    candidates: Vec<(ComputerKey, bool)>,
}

impl PlanRoute {
    // Learning that the computer we asked has also become main confirms
    // the route. Moving main elsewhere may have moved the session too.
    fn moved_elsewhere(&self, before: &Self, holder: ComputerKey) -> bool {
        self.owner != before.owner && self.owner != Some(holder)
    }

    // A holder's first signed-in hint can overtake its own reply. Only
    // another potential holder could put that reply in doubt. The default
    // main may change while the same absent computer keeps the sign-in.
    fn still_follows(&self, before: &Self, cache: &RentalCache, holder: ComputerKey, read: bool) -> bool {
        cache.holder.and_then(|(_, key)| key).or(self.owner) == Some(holder)
            && !(read && self.candidates.iter().any(|candidate|
                candidate.0 != holder && !before.candidates.contains(candidate)))
    }
}

struct Following {
    route: PlanRoute,
    holder: ComputerKey,
    // An immediate change reply can arrive before its announcement. Once
    // answered, the previous announcement needs no second request.
    seen: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
struct KnownAccount {
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    epoch: Option<u64>,
    signed_in: Option<bool>,
    rows: Option<Vec<Rental>>,
}

impl KnownAccount {
    fn digest(&self, account: &str) -> Option<String> {
        use sha2::{Digest, Sha256};
        if !self.signed_in? { return Some(OUT.into()); }
        let state = serde_json::to_vec(&(account, self.rows.as_ref()?)).ok()?;
        Some(encode(&Sha256::digest(state)[..12]))
    }

    // Sleep changes independently of billing. Keep that one bit of the account
    // cache per joined rental, so a sleep or wake never rewrites the plan list.
    fn sleep_path(file: &Path, rental: &Rental) -> Option<PathBuf> {
        use sha2::{Digest, Sha256};
        let Some(kuvo_protocol::json::Nullable::Value(key)) = &rental.computer_key else { return None };
        if !kuvo_peers::setup_lists::RentalPlan::of(rental).live() { return None; }
        let id = Sha256::new().chain_update(rental.id.as_bytes()).chain_update([0]).chain_update(key.as_bytes()).finalize();
        Some(file.with_extension(format!("{}.asleep-v1", encode(&id))))
    }

    fn load(file: &Path) -> Self {
        let mut known: Self = std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        for rental in known.rows.iter_mut().flatten() {
            if Self::sleep_path(file, rental).is_some_and(|path| path.is_file()) {
                rental.sleeping = Some(true);
            }
        }
        known
    }

    fn separate_sleep(&mut self, file: &Path) -> BTreeSet<PathBuf> {
        let mut asleep = BTreeSet::new();
        for rental in self.rows.iter_mut().flatten() {
            if let Some(sleeping) = rental.sleeping.take() {
                // As before, the list alone can't vouch for a holder's whole answer.
                self.digest = None;
                if sleeping && let Some(path) = Self::sleep_path(file, rental) {
                    asleep.insert(path);
                }
            }
        }
        asleep
    }

    fn save(mut self, file: &Path, mut previous: Self) -> std::io::Result<()> {
        let before = previous.separate_sleep(file);
        let now = self.separate_sleep(file);
        let mut writes: Vec<_> = now.difference(&before).map(|path| (path.clone(), Vec::new())).collect();
        let gone: Vec<_> = before.difference(&now).cloned().collect();
        if self != previous {
            writes.push((file.to_owned(), serde_json::to_vec(&self)?));
        }
        if writes.is_empty() && gone.is_empty() { return Ok(()); }
        let folder = file.parent().expect("account folder");
        kuvo_store::files::create_private_dirs(folder)?;
        kuvo_store::files::write_atomic_batch(folder, &writes, &gone, |_| {})
    }
}

#[derive(Clone)]
pub struct Account {
    peers: Reader,
    relay: Option<RelayHandle>,
    http: Option<reqwest::Client>,
    endpoint: Option<reqwest::Url>,
    home: PathBuf,
    setup: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    epoch: Arc<dyn Fn() -> Option<u64> + Send + Sync>,
    // The main computer on the relay's word (its lease's holder, while it hasn't lapsed).
    lease_holder: Arc<dyn Fn() -> Option<ComputerKey> + Send + Sync>,
    // Serializes sign-in and sign-out with purchases and avoids making a purchase with a
    // credential that's being replaced. Only account operations acquire it.
    gate: Arc<Mutex<()>>,
    cache: Arc<std::sync::Mutex<RentalCache>>,
    changed: tokio::sync::watch::Sender<u64>,
    // One change of what's enrolled at a time (`update_enrolled`).
    enrolling: Arc<std::sync::Mutex<()>>,
    // Exports of ended rentals to files a client here picked.
    exports: super::rental_export::Exports,
    // The last availability read, when, and which plans had ended then: whether an ended plan
    // can be taken again (read again once another ends).
    availability: Arc<std::sync::Mutex<Option<(Instant, Value, Vec<String>)>>>,
}

/// Whether `peer` is a rented computer of this setup whose plan ended (as last read).
pub(super) fn ended_rental(home: &Path, scope: &str, peer: &ComputerKey) -> bool {
    use sha2::{Digest, Sha256};
    let path = home.join("run/account").join(format!("{}.rentals.json", encode(&Sha256::digest(scope.as_bytes()))));
    let Some(known) = std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<KnownAccount>(&bytes).ok()) else { return false };
    let key = encode(peer);
    known.rows.into_iter().flatten().any(|rental| rental.state == RentalState::Ended
        && matches!(rental.computer_key, Some(kuvo_protocol::json::Nullable::Value(found)) if found == key))
}

pub(super) fn known_rental(home: &Path, scope: &str, peer: &ComputerKey) -> bool {
    use sha2::{Digest, Sha256};
    let path = home.join("run/account").join(format!("{}.rentals.json", encode(&Sha256::digest(scope.as_bytes()))));
    let Some(known) = std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<KnownAccount>(&bytes).ok()) else { return false };
    let key = encode(peer);
    known.rows.into_iter().flatten().any(|rental| matches!(rental.computer_key, Some(kuvo_protocol::json::Nullable::Value(found)) if found == key))
}

fn holder_hint(scope: &str, key: &ComputerKey) -> String {
    use sha2::{Digest, Sha256};
    encode(&Sha256::new().chain_update(scope).chain_update(key).finalize())
}

fn random_id() -> Option<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).ok()?;
    Some(encode(&bytes))
}

impl Account {
    /// Feedback is sent from this computer directly, without account credentials.
    pub(super) fn feedback_endpoint(&self) -> Option<(reqwest::Client, reqwest::Url)> {
        Some((self.http.clone()?, self.endpoint.as_ref()?.join("/v1/feedback").ok()?))
    }

    pub fn new(
        home: &Path,
        peers: Reader,
        relay: Option<RelayHandle>,
        setup: impl Fn() -> Option<String> + Send + Sync + 'static,
        epoch: impl Fn() -> Option<u64> + Send + Sync + 'static,
        lease_holder: impl Fn() -> Option<ComputerKey> + Send + Sync + 'static,
    ) -> std::io::Result<Self> {
        let endpoint = endpoint(
            kuvo_keeper::live_services::allows(LIVE_ENDPOINT),
            std::env::var("KUVO_TEST_ACCOUNT_URL").ok(),
            || kuvo_keeper::prepare_command::is_scratch(&kuvo_store::home::Home::new(home.to_owned())?),
        )?;
        let http = endpoint
            .as_ref()
            .map(|url| {
                reqwest::Client::builder()
                    .no_proxy()
                    .https_only(url.scheme() == "https")
                    // (The service sits behind a proxy that may turn away requests naming no client.)
                    .user_agent(kuvo_keeper::update_status::client_name(home))
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(TIMEOUT)
                    .build()
            })
            .transpose()
            .map_err(std::io::Error::other)?;
        let changed = tokio::sync::watch::channel(0).0;
        let told = changed.clone();
        let this = Self {
            peers,
            relay,
            http,
            endpoint,
            home: home.to_owned(),
            setup: Arc::new(setup),
            epoch: Arc::new(epoch),
            lease_holder: Arc::new(lease_holder),
            gate: Default::default(),
            cache: Default::default(),
            changed,
            enrolling: Default::default(),
            exports: super::rental_export::Exports::new(move || told.send_modify(|stamp| *stamp = stamp.wrapping_add(1))),
            availability: Default::default(),
        };
        if this.enabled() {
            this.listen();
        }
        Ok(this)
    }

    // An older main doesn't have the account routes. All updated computers use the same
    // first capable member rather than each signing into a separate account. An unheard
    // or merely offline main is never treated as old.
    fn owner(&self) -> Option<ComputerKey> {
        if !is_rental(&self.home)
            && let Ok(bytes) = std::fs::read(self.session_path(&(self.setup)()))
            && serde_json::from_slice::<Session>(&bytes).is_ok_and(|s| s.recovered)
        {
            return self.peers.view().roster.here;
        }
        self.default_owner()
    }

    fn default_owner(&self) -> Option<ComputerKey> {
        let view = self.peers.view();
        let roster = &view.roster;
        let main = roster.main.or(roster.here)?;
        // Never move the account bearer onto a rented guest. The persisted
        // account snapshot is used here because owner() is also called with
        // the in-memory cache locked. The guest refuses ownership itself.
        let scope = (self.setup)();
        let known: KnownAccount = if self.rental_enrollment_enabled() {
            std::fs::read(self.cache_path(&scope)).ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
        } else { KnownAccount::default() };
        let rented: BTreeSet<_> = known.rows.into_iter().flatten().filter_map(|rental| {
            match rental.computer_key {
                Some(kuvo_protocol::json::Nullable::Value(key)) => Some(key),
                _ => None,
            }
        }).collect();
        let eligible = |key: &ComputerKey| {
            !(Some(*key) == roster.here && is_rental(&self.home))
                && !rented.contains(&encode(key))
        };
        if eligible(&main) && (Some(main) == roster.here || !view.lacks(&main, FEATURE)) {
            return Some(main);
        }
        roster
            .members
            .iter()
            .filter(|m| view.advertises(&m.key, FEATURE))
            .map(|m| m.key)
            .chain(roster.here)
            .filter(eligible)
            .min()
    }

    /// Which computer holds the setup's main now, as its roster shows it, told on each signed-in
    /// account call (`Kuvo-Main-Computer: <setup> <computer key>`): once main has moved off a
    /// rented computer whose plan ended, the service no longer keeps it for being main.
    /// Only on the relay's word: a computer back from away may still take itself for main, while
    /// a sandbox took main meanwhile and stopped; naming the wrong one would let that sandbox, and
    /// all it wrote as main, be erased.
    fn main_computer(&self, scope: &Option<String>) -> Option<(&'static str, String)> {
        let main = (self.lease_holder)()?;
        Some(("kuvo-main-computer", format!("{} {}", scope.as_deref()?, encode(&main))))
    }

    fn session_path(&self, scope: &Option<String>) -> PathBuf {
        // Namespaced by the accepted setup: leaving one never signs the next one in.
        use sha2::{Digest, Sha256};
        let setup = scope.as_deref().unwrap_or("standalone");
        self.home.join("run/account").join(format!(
            "{}.json",
            encode(&Sha256::digest(setup.as_bytes()))
        ))
    }

    fn cache_path(&self, scope: &Option<String>) -> PathBuf {
        self.session_path(scope).with_extension("rentals.json")
    }

    fn enrolled_path(&self, scope: &Option<String>) -> PathBuf {
        self.session_path(scope).with_extension("places.json")
    }

    fn enrolled(&self, scope: &Option<String>) -> Enrolled {
        self.update_enrolled(scope, |_| false).unwrap_or_default()
    }

    /// Changes what's enrolled as it's saved now, so a checkout started meanwhile is never lost, and
    /// saves it if `change` says there's something new. None: it couldn't be saved.
    fn update_enrolled(&self, scope: &Option<String>, change: impl FnOnce(&mut Enrolled) -> bool) -> Option<Enrolled> {
        let _one = self.enrolling.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = self.enrolled_path(scope);
        // (One that can't be read now isn't taken for an empty one and written over.)
        let mut enrolled: Enrolled = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes).ok()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Enrolled::default(),
            Err(_) => return None,
        };
        // Older boxes rewrite only the fields they understand. Move the
        // buyer's old file out of their reach before using a single place.
        // A crash on either side of the atomic write resumes by checkout id.
        let legacy = self.session_path(scope).with_extension("enrolled.json");
        let importing = self.session_path(scope).with_extension("import.json");
        while importing.try_exists().ok()? || legacy.try_exists().ok()? {
            if !importing.try_exists().ok()? { kuvo_store::files::replace_synced(&legacy, &importing).ok()?; }
            enrolled.import(serde_json::from_slice(&std::fs::read(&importing).ok()?).ok()?);
            kuvo_store::files::write_atomic(&file, &serde_json::to_vec(&enrolled).ok()?).ok()?;
            kuvo_store::files::remove_file_synced(&importing).ok()?;
        }
        if change(&mut enrolled) {
            let bytes = serde_json::to_vec(&enrolled).ok()?;
            kuvo_store::files::create_private_dirs(file.parent().expect("account folder"))
                .and_then(|_| kuvo_store::files::write_atomic(&file, &bytes))
                .ok()?;
        }
        Some(enrolled)
    }

    /// Whether the rented computer `id` is in this setup, as far as this computer knows.
    fn is_here(&self, scope: &Option<String>, id: &str) -> bool {
        let rows = self.cache(scope).known.rows.clone().unwrap_or_default();
        rows.iter().find(|rental| rental.id == id).is_some_and(|rental| matches!(&rental.computer_key,
            Some(kuvo_protocol::json::Nullable::Value(key)) if kuvo_wire::keys::decode_exact::<32>(key).is_some_and(|key| self.peers.view().roster.member(&key).is_some())))
    }

    fn cache(&self, scope: &Option<String>) -> std::sync::MutexGuard<'_, RentalCache> {
        let mut cache = self.cache.lock().expect("account cache");
        if !cache.loaded || &cache.scope != scope {
            let known = KnownAccount::load(&self.cache_path(scope));
            *cache = RentalCache {
                scope: scope.clone(),
                loaded: true,
                known,
                revision: cache.revision.wrapping_add(1),
                ..Default::default()
            };
        }
        cache
    }

    fn remember(&self, cache: &mut RentalCache, mut known: KnownAccount) {
        known.epoch = (self.epoch)();
        if let Some(id) = cache.answer.as_ref().and_then(|a| a.account.as_deref()) {
            known.digest = known.digest(id);
        }
        if known == cache.known {
            return;
        }
        let previous = std::mem::replace(&mut cache.known, known);
        cache.revision = cache.revision.wrapping_add(1);
        if let Err(error) = cache.known.clone().save(&self.cache_path(&cache.scope), previous) {
            eprintln!("Saving the last known rentals: {error}");
        }
        self.changed
            .send_modify(|stamp| *stamp = stamp.wrapping_add(1));
    }

    /// The change response is the authority for this known rental, even if
    /// the next subscription-list read fails. Do not manufacture a partial list.
    fn remember_plan_change(&self, cache: &mut RentalCache, value: &Value) {
        cache.legacy_attempt = None;
        let Some(first) = rental_from_subscription(value) else { return };
        let Some(listed) = rentals_of_subscription(value) else { return };
        if let Some(plans) = &mut cache.answer
            && let Some(row) = plans.value["subscriptions"].as_array_mut()
                .and_then(|subs| subs.iter_mut().find(|row| row["id"] == value["id"]))
        {
            *row = value.clone();
        }
        let mut known = cache.known.clone();
        known.digest = None;
        // (A change is for every sandbox that goes on; one cancelled by itself keeps its plan to
        // its end. A service before several per checkout says only the first.)
        let mut changed = false;
        for row in known.rows.iter_mut().flatten().filter(|row| row.subscription_id == first.subscription_id) {
            let rental = listed.iter().find(|rental| rental.id == row.id).unwrap_or(&first);
            row.plan = rental.plan;
            row.billing = rental.billing;
            row.pending_plan = rental.pending_plan.clone();
            row.pending_billing = rental.pending_billing.clone();
            row.over_capacity = rental.over_capacity;
            row.renews = rental.renews.clone();
            row.status = rental.status.clone();
            changed = true;
        }
        if !changed { return; }
        self.remember(cache, known);
    }

    fn signed_out(&self, cache: &mut RentalCache, holder: Option<ComputerKey>) {
        cache.holder = None;
        cache.answer = None;
        cache.checkout = None;
        cache.removing.clear();
        self.remember(
            cache,
            KnownAccount {
                owner: holder.map(|key| encode(&key)),
                epoch: None,
                digest: Some(OUT.into()),
                signed_in: Some(false),
                rows: Some(vec![]),
            },
        );
    }

    // Authority and the complete result are checked under the same lock
    // that installs the rows. No caller applies the session separately.
    fn apply_lookup(&self, scope: &Option<String>, lookup: Lookup<'_>) -> Option<()> {
        if (self.setup)() != *scope { return None; }
        let mut cache = self.cache(scope);
        let view = self.peers.view();
        match lookup {
            Lookup::Service { account, revision, list } => {
                if self.owner() != view.roster.here { return None; }
                let mut rows = None;
                if let Some(value) = list {
                    rows = Some(rentals_from(value)?);
                    let previous = cache.answer.take();
                    if previous.is_none() {
                        // On restart even an identical list can now serve requests.
                        self.changed.send_modify(|stamp| *stamp = stamp.wrapping_add(1));
                    } else if previous.as_ref().is_some_and(|was| was.revision != revision) {
                        cache.checkout = None;
                    }
                    cache.answer = Some(ServicePlans {
                        revision, value: value.clone(),
                        checked_at: previous.as_ref().and_then(|was| was.checked_at),
                        account: previous.and_then(|was| was.account),
                    });
                } else {
                    let plans = cache.answer.as_ref()?;
                    if plans.account.as_deref() != account || plans.revision != revision { return None; }
                }
                let plans = cache.answer.as_mut()?;
                if let Some(id) = account {
                    plans.account = Some(id.to_owned());
                    plans.checked_at = Some(Instant::now());
                }
                if let Some(rows) = rows {
                    self.remember(&mut cache, KnownAccount {
                        owner: view.roster.here.map(|key| encode(&key)), epoch: None,
                        signed_in: Some(true), digest: None, rows: Some(rows),
                    });
                }
            }
            Lookup::Peer { holder, route, revision, call, answer, rows } => {
                // A reply from the previous holder can be a perfectly valid
                // sign-out for its old credential. It says nothing about ours.
                let now = self.plan_route(scope, &view);
                if self.session_path(scope).exists() || view.roster.member(&holder).is_none()
                    || now.moved_elsewhere(&route, holder)
                    || !now.still_follows(&route, &cache, holder, call.method == "GET")
                {
                    return None;
                }
                let value = &answer.value;
                let signed_out = call.path == ME && answer.status == 200
                    && value.get("account") == Some(&Value::Null);
                if signed_out || call.path == LIST && answer.status == 401 && value["reason"] == "signed_out" {
                    self.signed_out(&mut cache, Some(holder));
                } else if matches!(call.path.as_str(), ME | "kuvo/account/signin/verify")
                    && answer.status == 200 && cache.known.signed_in != Some(true)
                {
                    // An old holder sends no hint after sign-in. Let the next
                    // read fetch its rows without waiting out the signed-out interval.
                    cache.legacy_attempt = None;
                } else if rows || call.path == LIST && answer.status == 200 && cache.legacy && cache.revision == revision {
                    if answer.status != 200 { return None; }
                    let (digest, rows) = if rows {
                        let digest = value["digest"].as_str()?;
                        (Some(digest.to_owned()), serde_json::from_value(value["rows"].clone()).ok()?)
                    } else {
                        (None, rentals_from(value)?)
                    };
                    self.remember(&mut cache, KnownAccount {
                        owner: Some(encode(&holder)), epoch: None,
                        signed_in: Some(digest.as_deref() != Some(OUT)), digest, rows: Some(rows),
                    });
                } else if answer.status == 200 && changes_subscription(&call.method, &call.path) {
                    if cache.revision == revision {
                        self.remember_plan_change(&mut cache, value);
                    } else {
                        // The complete answer may have beaten this change home.
                        cache.legacy_attempt = None;
                    }
                }
            }
        }
        Some(())
    }

    fn valid(call: &Call) -> bool {
        let Some(route) = kuvo_protocol::route(&call.method, &call.path) else {
            return false;
        };
        if route.feature != FEATURE
            || call.path.contains('?')
            || call.path.contains('%')
            || call.path.contains("..")
            || !call
                .path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_'))
        {
            return false;
        }
        if call.path.len() > 250
            || call
                .body
                .as_ref()
                .is_some_and(|body| body.to_string().len() > 4096)
        {
            return false;
        }
        match (route.body, &call.body) {
            (Some(shape), value) => kuvo_protocol::check_shape(shape, value.as_ref()).is_ok(),
            (None, None) => true,
            _ => false,
        }
    }

    async fn call(&self, call: Call) -> Answer {
        if !Self::valid(&call) {
            return Answer::error(400, "invalid_request", "That isn't an account request.");
        }
        if !self.enabled() {
            return if call.path == ME {
                Answer::me_signed_out()
            } else {
                Answer::unavailable()
            };
        }
        let scope = (self.setup)();
        let view = self.peers.view();
        let here = view.roster.here;
        let owner = self.owner();
        let file = self.session_path(&scope);
        let rental = is_rental(&self.home);
        let path = call.path.as_str();
        let recovery = call.body.as_ref().and_then(|b| b["challengeId"].as_str())
            .is_some_and(|id| id.starts_with("recover:"));
        if recovery && path == "kuvo/account/signin/verify" {
            return self.local(call, scope, true).await;
        }
        if owner == here && file.exists() {
            let answer = self.local(call.clone(), scope.clone(), false).await;
            // A retired bearer is never retried for a mutation. A read can
            // immediately find the new holder, even during the first wake.
            if call.method != "GET" || file.exists() || (self.setup)() != scope {
                return answer;
            }
        }

        // The service hint only selects a member for an account call. It can
        // never select a destination for a credential transfer.
        let holder = if scope.is_some() && !view.roster.members.is_empty() && !file.exists() {
            let refresh = path == ME || path.starts_with("kuvo/account/signin/");
            self.find_holder(&scope, refresh).await
        } else { None };
        if (self.setup)() != scope { return Answer::unavailable(); }
        // A transfer can finish while the service looks up the old holder.
        let target = if file.exists() { self.owner() } else { holder.or_else(|| self.owner()) };
        if holder.is_some() && path == "kuvo/account/signin/start" {
            // A live session already exists. Only local recovery may replace it.
            return self.local(call, scope, true).await;
        }
        if holder.is_some() && path == "kuvo/account/signin/verify" {
            return Answer::error(409, "already_signed_in", "This setup is already signed in.");
        }
        let answer = if target == here {
            self.local(call.clone(), scope.clone(), false).await
        } else if let Some(key) = target {
            self.forward(&call, scope.clone(), key, false).await
        } else {
            Answer::unavailable()
        };
        if answer.status != 503 || rental || scope.is_none() || (self.setup)() != scope || file.exists() {
            return answer;
        }
        if path == "kuvo/account/availability" {
            return self.local(call, scope, true).await;
        }
        if path == "kuvo/account/signin/start" {
            let known = self.cache(&scope).known.clone();
            if known.signed_in == Some(true) && known.owner.as_deref()
                .and_then(kuvo_wire::keys::decode_exact::<32>).is_some_and(|key| view.roster.member(&key).is_some())
            {
                return self.local(call, scope, true).await;
            }
        }
        answer
    }

    async fn find_holder(&self, scope: &Option<String>, refresh: bool) -> Option<ComputerKey> {
        let id = scope.as_deref()?;
        if !refresh {
            let cache = self.cache(scope);
            if let Some((at, key)) = cache.holder && at.elapsed() < Duration::from_secs(60) {
                return key;
            }
            if !cache.legacy && cache.known.signed_in == Some(false) { return None; }
        }
        self.lookup_holder(scope, id).await.flatten()
    }

    // No reply is different from the service confirming that nobody holds a session.
    async fn lookup_holder(&self, scope: &Option<String>, id: &str) -> Option<Option<ComputerKey>> {
        let url = self.endpoint.as_ref()?.join("/v1/signin/holder").ok()?;
        let response = self.http.as_ref()?.post(url).json(&json!({"setupId":id}))
            .send().await.ok()?.error_for_status().ok()?;
        let value: Value = response.json().await.ok()?;
        let key = match value.get("holder")? {
            Value::Null => None,
            Value::String(digest) => Some(self.peers.view().roster.members.iter()
                .find(|member| holder_hint(id, &member.key) == *digest)?.key),
            _ => return None,
        };
        if (self.setup)() == *scope {
            self.cache(scope).holder = Some((Instant::now(), key));
        }
        Some(key)
    }

    fn plan_route(&self, scope: &Option<String>, view: &kuvo_peers::setup_lists::View) -> PlanRoute {
        let owner = self.owner();
        let candidates = view.roster.members.iter().filter(|p| !view.away(&p.key))
            .filter_map(|p| {
                let legacy = view.advertises(&p.key, FEATURE) && view.lacks(&p.key, "line.plan-hint");
                let active = view.plan_hints.get(&p.key).is_some_and(|hint| hint != OUT);
                (legacy || active).then_some((p.key, legacy))
            }).collect();
        PlanRoute {
            scope: scope.clone(), owner, away: owner.is_some_and(|k| view.away(&k)),
            connected: view.relay_connected, candidates,
        }
    }

    async fn forward(&self, call: &Call, scope: Option<String>, owner: ComputerKey, rows: bool) -> Answer {
        let view = self.peers.view();
        let route = self.plan_route(&scope, &view);
        let revision = self.cache(&scope).revision;
        let session = call.path == ME;
        // A saved "away" can predate a reconnect. Only the relay's response
        // to a current read can justify offering to move the sign-in.
        if !view.relay_connected || !view.advertises(&owner, FEATURE) || !session && view.away(&owner) {
            return Answer::unavailable();
        }
        let Some(host) = view.roster.member(&owner).and_then(|m| m.host()) else {
            return Answer::unavailable();
        };
        let Some(relay) = &self.relay else {
            return Answer::unavailable();
        };
        let timeout = match call.path.as_str() {
            ME | "kuvo/account/availability" => Duration::from_secs(3),
            _ => TIMEOUT + Duration::from_secs(3),
        };
        let mut repeated = false;
        loop {
            let Some(mut events) = relay.subscribe() else { return Answer::unavailable() };
            let Some(id) = random_id() else { return Answer::unavailable() };
            let mut entry = json!({"id":id,"setup":scope,"call":call});
            if call.path == LIST { entry["plans"] = json!(if rows { "rows" } else { "page" }); }
            let mail = account_mail("accountCall", entry);
            // An address-only failure can belong to earlier mail, even after
            // the holder reconnects. Only /me needs proof about this send.
            let mut delivery = None;
            let sent = if session {
                let (failed, receiver) = tokio::sync::oneshot::channel();
                delivery = Some(receiver);
                relay.sender.owner_mail(host.clone(), vec![mail], failed).await
            } else {
                relay.sender.mail(host.clone(), mail).await
            };
            if sent.is_err() { return Answer::unavailable(); }
            let reply = async {
                loop {
                    match events.recv().await {
                        Ok(event) => {
                            if let RelayEvent::Mail { key, envelope, .. } = event.as_ref()
                                && *key == owner
                                && let Some(answer) = envelope.0.get("accountAnswer")
                                && answer["id"] == id
                                && answer["setup"] == scope.as_deref().map_or(Value::Null, Value::from)
                                && let Ok(answer) = serde_json::from_value::<Answer>(answer["answer"].clone())
                            {
                                return answer;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => return Answer::unavailable(),
                    }
                }
            };
            // A closed channel means no refusal. If Computers is still
            // connecting, leave the normal retry deadline in place.
            let refused = async {
                delivery?.await.ok()?;
                self.peers.view().listed_away(&owner, self.peers.now()).then_some(())
            };
            let unreachable = tokio::select! {
                Some(()) = refused => true,
                received = tokio::time::timeout(timeout, reply) => {
                    if let Ok(answer) = received {
                        let answer = if rows { answer } else { forwarded(call, answer) };
                        let lookup = Lookup::Peer { holder: owner, route, revision, call, answer: &answer, rows };
                        return if self.apply_lookup(&scope, lookup).is_some() { answer } else { Answer::unavailable() };
                    }
                    false
                }
            };

            // Only a missing /me reply gets a second try. Never repeat a
            // mutation, a service refusal or a read of a superseded holder.
            if !session || (self.setup)() != scope || self.session_path(&scope).exists() {
                return Answer::unavailable();
            }
            let view = self.peers.view();
            let now = self.plan_route(&scope, &view);
            let cache = self.cache(&scope);
            let holder = cache.holder.and_then(|(_, key)| key);
            if !view.relay_connected || !now.still_follows(&route, &cache, owner, true)
                || view.roster.member(&owner).and_then(|m| m.host()).as_ref() != Some(&host)
            {
                return Answer::unavailable();
            }
            if unreachable && view.listed_away(&owner, self.peers.now()) && !is_rental(&self.home)
                && (holder == Some(owner) || cache.known.signed_in == Some(true)
                    && cache.known.owner.as_deref() == Some(encode(&owner).as_str()))
                && let Some(member) = view.roster.member(&owner)
            {
                return Answer {
                    status: 503,
                    value: json!({
                        "reason":"holder_away", "title":format!("Signed in on {}", member.name),
                        "message":"Sign in here to use your Kuvo Account on this computer.",
                        "action":{"label":"Sign In","route":"kuvo/account/signin/start"}
                    }),
                };
            }
            if repeated || now.moved_elsewhere(&route, owner) { return Answer::unavailable(); }
            repeated = true;
        }
    }

    fn listen(&self) {
        let Some(relay) = self.relay.clone() else {
            return;
        };
        let Some(mut events) = relay.subscribe() else {
            return;
        };
        let this = self.clone();
        tokio::spawn(async move {
            // No retries of a payment or sign-in over the relay. A lost answer can be checked
            // with the read routes; the same ID is never intentionally sent twice.
            let mut jobs = tokio::task::JoinSet::new();
            let mut recent: VecDeque<(ComputerKey, String, Instant)> = VecDeque::new();
            loop {
                while jobs.try_join_next().is_some() {}
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                let RelayEvent::Mail { key, envelope, .. } = event.as_ref() else {
                    continue;
                };
                let now = kuvo_peers::setup_lists::system_clock();
                if envelope
                    .0
                    .get("at")
                    .and_then(Value::as_i64)
                    .is_none_or(|at| now.abs_diff(at) > 120_000)
                {
                    continue;
                }
                if let Some(entry) = envelope.0.get("accountProbe") {
                    if this.owner() != Some(*key)
                        || entry["setup"]
                            != (this.setup)().as_deref().map_or(Value::Null, Value::from)
                    {
                        continue;
                    }
                    let Some(host) = this
                        .peers
                        .view()
                        .roster
                        .member(key)
                        .and_then(|member| member.host())
                    else {
                        continue;
                    };
                    // A verification already in flight can still save a session. Never
                    // affirm that a computer holds none while its account operation is busy.
                    let holding = match this.gate.try_lock() {
                        Ok(_lock) => this.session_path(&(this.setup)()).exists(),
                        Err(_) => true,
                    };
                    let _ = relay.sender.mail(host, account_mail("accountProbed", json!({"id":entry["id"], "setup":entry["setup"], "holding":holding}))).await;
                    continue;
                }
                let resolve = envelope.0.get("rentalResolve");
                if let Some(entry) = resolve.or_else(|| envelope.0.get("accountTransfer")) {
                    let Some(scope) = (this.setup)() else { continue };
                    let scoped = Some(scope.clone());
                    let sender = encode(key);
                    // A reply about a previous target must be possible
                    // while its own account transfer waits for us.
                    let _lock = if resolve.is_none() { Some(this.gate.lock().await) } else { None };
                    let view = this.peers.view();
                    let Some(host) = view.roster.member(key).and_then(|peer| peer.host()) else { continue };
                    if is_rental(&this.home) || entry["setup"] != scope || (this.setup)() != scoped
                        || view.advertises(key, "rental.guest") || known_rental(&this.home, &scope, key)
                        || this.update_enrolled(&scoped, |_| false).is_none_or(|here| here.invited.contains(&sender))
                    {
                        continue;
                    }
                    let member = |key: &str| kuvo_wire::keys::decode_exact::<32>(key)
                        .is_some_and(|key| view.roster.member(&key).is_some());
                    // A former target may have accepted this delivery before
                    // main moved again. Otherwise refuse it durably, including
                    // any copy still in flight, before allowing redirection.
                    if resolve.is_some() {
                        let Some(turn) = entry["turn"].as_u64() else { continue };
                        let Some(saved) = this.update_enrolled(&scoped, |here| here.decide(&sender, turn, None, member)) else { continue };
                        if let Some(accepted) = saved.receipt(&sender, turn) {
                            let _ = relay.sender.mail(host, settlement(&scope, turn, accepted)).await;
                        }
                        continue;
                    }
                    if this.owner() != view.roster.here { continue; }
                    let Ok(session) = entry.get("session").map(|v| serde_json::from_value::<Session>(v.clone())).transpose() else {
                        continue;
                    };
                    let file = this.session_path(&scoped);
                    let missing = if let Some(session) = &session {
                        match std::fs::read(&file) {
                            Ok(bytes) if serde_json::from_slice::<Session>(&bytes).ok().as_ref() == Some(session) => false,
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                            _ => continue,
                        }
                    } else { false };
                    let mut changed = false;
                    let mut turn = None;
                    if let Some(value) = entry.get("rentals") {
                        let Some(places) = Handover::read(value) else { continue };
                        let number = places.turn;
                        let Some(saved) = this.update_enrolled(&scoped, |here| {
                            changed = here.decide(&sender, number, Some(places), member);
                            changed
                        }) else { continue };
                        match saved.receipt(&sender, number) {
                            Some(true) => turn = Some(number),
                            Some(false) => {
                                // Our refusal may have been lost and main
                                // may already have come back here.
                                let _ = relay.sender.mail(host, settlement(&scope, number, false)).await;
                                continue;
                            }
                            None => continue,
                        }
                        if !changed && missing {
                            // A duplicate cannot sign us back in. If a crash
                            // separated the two writes the sender can still
                            // transfer the session after validating it.
                            let _ = relay.sender.mail(host, transfer_receipt(&scope, None, turn)).await;
                            continue;
                        }
                    } else if session.is_none() { continue; }
                    if let Some(session) = &session && missing && !this.save_session(&file, session) { continue; }
                    if missing || changed {
                        let mut cache = this.cache(&scoped);
                        cache.answer = None;
                        cache.refresh = true;
                        if let Some(age) = entry["checkoutAge"].as_u64().filter(|age| *age < 1800) {
                            cache.checkout = Instant::now().checked_sub(Duration::from_secs(age));
                        }
                        if session.is_some() {
                            let mut known = cache.known.clone();
                            known.signed_in = Some(true);
                            known.owner = this.owner().map(|key| encode(&key));
                            this.remember(&mut cache, known);
                        }
                        this.changed.send_modify(|stamp| *stamp = stamp.wrapping_add(1));
                    }
                    let _ = relay.sender.mail(host, transfer_receipt(&scope, session.as_ref(), turn)).await;
                    continue;
                }
                let Some(entry) = envelope.0.get("accountCall") else {
                    continue;
                };
                let Some(id) = entry["id"].as_str().filter(|id| id.len() == 32) else {
                    continue;
                };
                let Some(scope) = (this.setup)() else {
                    continue;
                };
                if entry["setup"] != scope
                    || this.owner() != this.peers.view().roster.here
                    || jobs.len() >= 16
                {
                    continue;
                }
                let Some(host) = this.peers.view().roster.member(key).and_then(|m| m.host()) else {
                    continue;
                };
                let export = entry["export"].as_str().map(str::to_owned);
                let renewal = entry["renew"].as_str().map(str::to_owned);
                let call = serde_json::from_value::<Call>(entry["call"].clone()).ok().filter(Self::valid);
                if call.is_some() == export.is_some() { continue; }
                let rows = entry["plans"] == "rows";
                let page = entry["plans"] == "page";
                recent.retain(|(_, _, seen)| seen.elapsed() < Duration::from_secs(120));
                if recent
                    .iter()
                    .any(|(sender, previous, _)| sender == key && previous == id)
                    || recent.len() >= 1024
                {
                    continue;
                }
                recent.push_back((*key, id.to_owned(), Instant::now()));
                let (id, sender, account, relay) = (id.to_owned(), *key, this.clone(), relay.clone());
                jobs.spawn(async move {
                    if let Some(rental) = export {
                        account.send_export(&scope, sender, &id, &rental, renewal.as_deref()).await;
                        return;
                    }
                    let Some(call) = call else { return };
                    // A sandbox can't rent more of them: each would be let in here.
                    let rents = call.method == "POST" && call.path == "kuvo/account/holds";
                    // (Invited here, or by the computer that was main before.)
                    let sandbox = || known_rental(&account.home, &scope, &sender)
                        || account.update_enrolled(&Some(scope.clone()), |_| false).is_none_or(|enrolled| enrolled.invited.contains(&encode(&sender)));
                    let answer = if call.path == LIST && !page {
                        // Older callers expect the whole list. A current member only
                        // needs the rows and their fingerprint from the same read.
                        let _lock = account.gate.lock().await;
                        let scoped = Some(scope.clone());
                        let stale = {
                            let cache = account.cache(&scoped);
                            match &cache.answer {
                                Some(plans) => plans.checked_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(60)),
                                None => account.session_path(&scoped).exists(),
                            }
                        };
                        let verified = !stale || account.check_saved(&scoped).await == Some(true);
                        let cache = account.cache(&scoped);
                        if !verified || account.owner() != account.peers.view().roster.here || (account.setup)() != scoped {
                            Answer::unavailable()
                        } else if rows && cache.known.digest.is_some()
                            && (cache.answer.is_some() || cache.known.signed_in == Some(false)) {
                            Answer { status: 200, value: json!({"rows":rows_for_peers(&cache.known.rows),"digest":cache.known.digest}) }
                        } else if let Some(plans) = &cache.answer {
                            Answer { status: 200, value: plans.value.clone() }
                        } else if cache.known.signed_in == Some(false) {
                            Answer::signed_out()
                        } else { Answer::unavailable() }
                    } else if rents && sandbox() {
                        Answer::error(409, "rent_elsewhere", "Rent a sandbox from one of your own computers.")
                    } else {
                        account.local(call, Some(scope.clone()), false).await
                    };
                    let _ = relay
                        .sender
                        .mail(
                            host,
                            account_mail(
                                "accountAnswer",
                                json!({"id":id,"setup":scope,"answer":answer}),
                            ),
                        )
                        .await;
                });
            }
        });
    }

    // A sleeping computer may wake with a retired token, even if it is still main.
    // Only a definitive refusal can discard it. Do not hand off an unchecked token.
    // The caller holds the account gate through verification and use.
    async fn check_saved(&self, scope: &Option<String>) -> Option<bool> {
        let file = self.session_path(scope);
        if is_rental(&self.home) || (self.setup)() != *scope { return None; }
        // An interrupted check is still due, even inside the previous minute.
        if let Some(plans) = &mut self.cache(scope).answer { plans.checked_at = None; }
        let session: Session = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
        let url = self.endpoint.as_ref()?.join("/v1/me").ok()?;
        let mut request = self.http.as_ref()?.get(url).bearer_auth(&session.token);
        if let Some(id) = scope && let Some(here) = self.peers.view().roster.here
            && self.owner() == Some(here)
        {
            request = request.header("kuvo-account-holder", format!("{id} {}", holder_hint(id, &here)));
        }
        let response = request.header(REVISION, "1").send().await.ok()?;
        if response.status().is_success() {
            if (self.setup)() != *scope || self.owner() != self.peers.view().roster.here { return Some(true); }
            let revision = response.headers().get(REVISION).and_then(|h| h.to_str().ok()).map(str::to_owned);
            let me = response.json::<Value>().await.ok()?;
            let account = Some(me["account"]["id"].as_str()?);
            if let Some(revision) = revision
                && self.apply_lookup(scope, Lookup::Service { account, revision, list: None }).is_some()
            {
                return Some(true);
            }
            let call = Call { method: "GET".into(), path: LIST.into(), body: None };
            let answer = self.request(call, scope.clone(), false, account).await;
            return (answer.status == 200).then_some(true);
        }
        if response.status() == StatusCode::UNAUTHORIZED
            && response.json::<Value>().await.ok()?["error"] == "signed_out"
            && (self.setup)() == *scope
        {
            self.retire(scope)?;
            return Some(false);
        }
        None
    }

    // A refused credential might have been replaced elsewhere. Stop serving it
    // and let holder discovery distinguish recovery from an actual sign-out.
    fn retire(&self, scope: &Option<String>) -> Option<()> {
        std::fs::remove_file(self.session_path(scope)).ok()?;
        self.cache(scope).answer = None;
        self.changed.send_modify(|stamp| *stamp = stamp.wrapping_add(1));
        Some(())
    }

    // A recovered sign-in can stay on another personal computer.
    // Without a local sign-in use the same holder whose encrypted
    // subscription reply and announcement we have accepted. A service
    // lookup alone cannot direct a purchase, let alone the credential.
    fn delivery_owner(&self, scope: &Option<String>) -> Option<ComputerKey> {
        if !self.session_path(scope).exists() {
            let cache = self.cache(scope);
            if let Some((_, Some(key))) = cache.holder
                && cache.known.owner.as_deref() == Some(encode(&key).as_str())
                && cache.known.signed_in == Some(true)
                && let Some(hint) = self.peers.view().plan_hints.get(&key)
                && cache.known.digest.as_ref() == Some(hint)
            {
                return Some(key);
            }
        }
        self.owner()
    }

    /// Called on owner or availability changes, also for an upgraded
    /// buyer whose session already moved. Only a delivery in progress
    /// needs a retry. A session receipt doesn't settle a purchase.
    async fn deliver(&self, relay: &RelayHandle, setup: &kuvo_setup::SetupHandle, scope_id: &str, session_due: bool) -> bool {
        let scope = Some(scope_id.to_owned());
        let view = self.peers.view();
        if !view.relay_connected || is_rental(&self.home) { return false; }
        let Some(saved) = self.update_enrolled(&scope, |here| {
            here.destination().is_some() && setup.queue_setup()
                .is_some_and(|current| current.id == scope_id && here.retired(&current.removed_computers))
        }) else { return false };
        if !session_due && !saved.forward && saved.destination().is_none() { return false; }
        let Some(owner) = self.delivery_owner(&scope) else { return false };
        let outstanding = saved.destination().and_then(kuvo_wire::keys::decode_exact::<32>);
        // An outstanding receipt concerns only the places. The new owner
        // can take the sign-in even if the previous target never answers.
        let target = if session_due { owner } else { outstanding.unwrap_or(owner) };
        if Some(target) == view.roster.here || view.away(&target) || !view.advertises(&target, FEATURE)
            || view.advertises(&target, "rental.guest") || known_rental(&self.home, scope_id, &target)
            || saved.invited.contains(&encode(&target)) { return false; }
        let Some(host) = view.roster.member(&target).and_then(|m| m.host()) else { return false };
        let resolve = target != owner;
        let capable = view.advertises(&target, kuvo_peers::setup_lists::RENTAL_PLACES);
        let work = capable && outstanding.map_or(saved.forward, |prior| prior == target);
        if !work && (resolve || !session_due) { return false; }
        let Ok(_lock) = self.gate.try_lock() else { return true };
        if (self.setup)() != scope || self.delivery_owner(&scope) != Some(owner) { return false; }
        let Some(mut events) = relay.subscribe() else { return false };
        let recipient = encode(&target);
        let session = if session_due && !resolve {
            if self.owner() != Some(target) { return false; }
            let Ok(bytes) = std::fs::read(self.session_path(&scope)) else { return false };
            let Ok(session) = serde_json::from_slice::<Session>(&bytes) else { return false };
            Some(session)
        } else { None };
        let places = if work {
            let epoch = (self.epoch)().unwrap_or_default();
            let Some(saved) = self.update_enrolled(&scope, |here| {
                here.sending_to(&recipient, epoch, kuvo_store::now_ms_u64(), |key| {
                    setup.rental_provisional(key, scope_id) == Some(false)
                })
            }) else { return true };
            saved.for_holder(&recipient)
        } else { None };
        let turn = places.as_ref().map(|work| work.turn);
        let mail = if resolve {
            let Some(number) = turn else { return false };
            resolution(scope_id, number)
        } else {
            if session.is_none() && places.is_none() { return false; }
            let age = self.cache(&scope).checkout.map(|started| started.elapsed().as_secs());
            transfer_mail(scope_id, session.as_ref(), places, age)
        };
        if relay.sender.mail(host, mail).await.is_err() { return true; }
        let response = tokio::time::timeout(Duration::from_secs(3), async {
            while let Ok(event) = events.recv().await {
                let RelayEvent::Mail { key, envelope, .. } = event.as_ref() else { continue };
                if *key != target { continue; }
                if turn.is_some() && let Some(ack) = envelope.0.get("rentalSettled")
                    && ack["setup"] == scope_id && ack["turn"].as_u64() == turn
                    && let Some(accepted) = ack["accepted"].as_bool()
                {
                    return Some((false, Some(accepted)));
                }
                if !resolve && let Some(ack) = envelope.0.get("accountTransferred")
                    && ack["setup"] == scope_id
                {
                    let signed_in = session.as_ref().is_some_and(|s| ack["sessionId"] == s.session_id);
                    let delivered = turn.is_some() && ack["rentals"].as_u64() == turn;
                    if signed_in || delivered {
                        return Some((signed_in, delivered.then_some(true)));
                    }
                }
            }
            None
        }).await.ok().flatten();
        let Some((signed_in, decision)) = response else { return true };
        if (self.setup)() != scope { return false; }
        if let (Some(number), Some(accepted)) = (turn, decision) {
            if self.update_enrolled(&scope, |here| here.settle(&recipient, number, accepted)).is_none() {
                return true;
            }
            self.changed.send_modify(|stamp| *stamp = stamp.wrapping_add(1));
        }
        if session.is_some() && self.owner() == Some(target) {
            if !signed_in {
                self.cache(&scope).refresh = true;
            } else {
                if std::fs::remove_file(self.session_path(&scope)).is_err() { return true; }
                self.changed.send_modify(|stamp| *stamp = stamp.wrapping_add(1));
            }
        }
        false
    }

    // Move a saved session when an accepted change makes another computer its owner (including
    // the original main gaining this feature). Keep the source until the destination durably
    // accepts it. Never transfer to a computer outside the accepted setup.
    fn follow_owner(&self, setup: kuvo_setup::SetupHandle) {
        let Some(relay) = self.relay.clone() else {
            return;
        };
        let this = self.clone();
        let mut peers = this.peers.clone();
        tokio::spawn(async move {
            let mut checked = None;
            let mut changes = this.changed.subscribe();
            let mut resumes = kuvo_os::power::watch_resumes();
            let mut next_check = tokio::time::Instant::now();
            loop {
                let scope = (this.setup)();
                let saved = this.session_path(&scope).exists() && !is_rental(&this.home);
                let pending = saved && this.owner() != this.peers.view().roster.here;
                let connected = peers.view().relay_connected;
                let state = (scope.clone(), connected, pending);
                // Opening Plans can discover a pending change between session checks.
                if saved {
                    let cache = this.cache(&scope);
                    if cache.preparing() {
                        next_check = next_check.min(tokio::time::Instant::now() + Duration::from_secs(5));
                    }
                }
                if !saved {
                    checked = None;
                } else if std::mem::take(&mut this.cache(&scope).refresh)
                    || checked.as_ref().map(|(last, _)| last) != Some(&state)
                    || tokio::time::Instant::now() >= next_check
                {
                    let active = {
                        let _guard = this.gate.lock().await;
                        this.check_saved(&scope).await == Some(true)
                    };
                    checked = Some((state, active));
                    let mut cache = this.cache(&scope);
                    if cache.checkout.is_some_and(|at| at.elapsed() >= Duration::from_secs(1800)) {
                        cache.checkout = None;
                    }
                    let fast = cache.preparing() || cache.checkout.is_some();
                    // A failed check never postpones the next ordinary one.
                    let interval = if fast { Duration::from_secs(5) } else { session_interval() };
                    next_check = tokio::time::Instant::now() + if active { interval }
                        else { interval.min(Duration::from_secs(15)) };
                }
                let retry = if let Some(scope_id) = scope.as_deref() {
                    this.deliver(&relay, &setup, scope_id, pending && matches!(checked, Some((_, true)))).await
                } else { false };
                tokio::select! {
                    changed = peers.changed() => if changed.is_err() { break },
                    () = tokio::time::sleep(Duration::from_secs(5)), if retry => {},
                    () = tokio::time::sleep_until(next_check), if saved => {},
                    Ok(()) = resumes.changed() => { checked = None; },
                    _ = changes.changed() => {},
                }
            }
        });
    }

    fn save_session(&self, file: &Path, session: &Session) -> bool {
        let Ok(bytes) = serde_json::to_vec(session) else {
            return false;
        };
        kuvo_store::files::create_private_dirs(file.parent().expect("account folder"))
            .and_then(|_| kuvo_store::files::write_atomic(file, &bytes))
            .is_ok()
    }

    /// When becoming owner with no saved credential, first find out whether any of the
    /// capable members still holds it. Refusing an uncertain change is preferable to
    /// opening a second account; a holder moves its session as soon as the owner changes.
    async fn confirm_no_session(&self, scope: &Option<String>) -> bool {
        let owner = self.owner().map(|key| encode(&key));
        {
            let cache = self.cache(scope);
            if cache.known.owner == owner
                && cache.known.signed_in == Some(false)
                && cache.known.epoch == (self.epoch)()
                && self.peers.view().roster.main == self.peers.view().roster.here
            {
                return true;
            }
        }
        let view = self.peers.view();
        let candidates: Vec<_> = view
            .roster
            .members
            .iter()
            .filter(|member| !view.lacks(&member.key, FEATURE))
            .collect();
        if candidates.is_empty() {
            return true;
        }
        let Some(relay) = &self.relay else {
            return false;
        };
        let Some(mut events) = relay.subscribe() else {
            return false;
        };
        let Some(id) = random_id() else {
            return false;
        };
        let mut waiting = BTreeSet::new();
        for candidate in candidates {
            let Some(host) = candidate.host() else {
                return false;
            };
            if relay
                .sender
                .mail(
                    host,
                    account_mail("accountProbe", json!({"id":id,"setup":scope})),
                )
                .await
                .is_err()
            {
                return false;
            }
            waiting.insert(candidate.key);
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            while let Ok(event) = events.recv().await {
                if let RelayEvent::Mail { key, envelope, .. } = event.as_ref()
                    && waiting.contains(key)
                    && let Some(entry) = envelope.0.get("accountProbed")
                    && entry["id"] == id
                    && entry["setup"] == scope.as_deref().map_or(Value::Null, Value::from)
                {
                    if entry["holding"] != false {
                        return false;
                    }
                    waiting.remove(key);
                    if waiting.is_empty() {
                        return true;
                    }
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }

    async fn local(&self, call: Call, scope: Option<String>, recovering: bool) -> Answer {
        // A person opening Plans needs current room to change plans, which
        // isn't covered by the revision used by background checks.
        let _lock = self.gate.lock().await;
        self.request(call, scope, recovering, None).await
    }

    async fn request(&self, call: Call, scope: Option<String>, recovering: bool, account: Option<&str>) -> Answer {
        if is_rental(&self.home) || (self.setup)() != scope {
            return Answer::unavailable();
        }
        if recovering {
            if scope.is_none() || !matches!(call.path.as_str(),
                "kuvo/account/availability" | "kuvo/account/signin/start" | "kuvo/account/signin/verify")
            {
                return Answer::unavailable();
            }
        } else if self.owner() != self.peers.view().roster.here {
            return Answer::unavailable();
        }
        let file = self.session_path(&scope);
        let session: Option<Session> = match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(saved) => Some(saved),
                Err(_) => return Answer::unavailable(),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Answer::unavailable(),
        };
        let path = call.path.strip_prefix("kuvo/account/").unwrap_or_default();
        let anonymous_waitlist = path == "waitlist"
            && call.method == "POST"
            && session.is_none()
            && call
                .body
                .as_ref()
                .is_some_and(|body| body["email"].is_string());
        let public =
            matches!(path, "availability" | "signin/start" | "signin/verify") || anonymous_waitlist;
        if !recovering && session.is_none() && path != "availability" && !anonymous_waitlist {
            // Leadership may have changed while its previous owner was away. Don't turn a
            // known signed-in setup into separate accounts; wait for the owner to send it.
            if !self.confirm_no_session(&scope).await
                || (self.setup)() != scope
                || self.owner() != self.peers.view().roster.here
            {
                return Answer::unavailable();
            }
            self.signed_out(&mut self.cache(&scope), self.owner());
            if !public {
                return if path == "me" {
                    Answer::me_signed_out()
                } else {
                    Answer::signed_out()
                };
            }
        } else if session.is_some() && path.starts_with("signin/") {
            return Answer::error(409, "already_signed_in", "This setup is already signed in.");
        }
        let Some(base) = &self.endpoint else {
            return Answer::unavailable();
        };
        let replacing = recovering && path == "signin/verify";
        let service_path = if replacing { "signin/recover" } else { path };
        let Ok(url) = base.join(&format!("/v1/{service_path}")) else {
            return Answer::unavailable();
        };
        let Ok(method) = reqwest::Method::from_bytes(call.method.as_bytes()) else {
            return Answer::unavailable();
        };
        let Some(http) = &self.http else {
            return Answer::unavailable();
        };
        let mut request = http.request(method, url);
        if path == "subscriptions" { request = request.header(REVISION, "1"); }
        // Availability is public, but signed in the service also shows the plans an admin granted
        // this account (on sale to it even while sales are paused).
        if (!public || path == "availability") && let Some(session) = &session {
            request = request.bearer_auth(&session.token);
            if let Some((name, value)) = self.main_computer(&scope) {
                request = request.header(name, value);
            }
            if path == "me" && let Some(id) = &scope && let Some(key) = self.peers.view().roster.here {
                request = request.header("kuvo-account-holder", format!("{id} {}", holder_hint(id, &key)));
            }
        }
        // How many computers a checkout may let in: as chosen here, never as the service answers.
        // (A plan taken again: its sandbox, if that never joined.)
        let chosen = call.body.as_ref().map_or(0, |body| match body["resubscribe"].as_str() {
            Some(again) => u64::from(!self.is_here(&scope, again)),
            None => body["count"].as_u64().unwrap_or(1),
        });
        if let Some(mut body) = call.body {
            if path == "signin/start" {
                let id = body
                    .as_object_mut()
                    .and_then(|fields| fields.remove("idempotencyKey"))
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .or_else(random_id);
                let Some(id) = id else {
                    return Answer::unavailable();
                };
                request = request.header("idempotency-key", id);
            }
            if path == "holds" && call.method == "POST" && self.rental_enrollment_enabled() && let Some(scope) = scope.as_deref() {
                body["setupId"] = json!(scope);
            }
            if path == "signin/verify" {
                let view = self.peers.view();
                body["label"] = json!(view.roster.name);
                if let Some(id) = &scope && let Some(key) = view.roster.here {
                    body["setupId"] = json!(id);
                    body["holder"] = json!(holder_hint(id, &key));
                }
                if replacing {
                    let Some(challenge) = body["challengeId"].as_str().and_then(|id| id.strip_prefix("recover:")) else {
                        return Answer::unavailable();
                    };
                    body["challengeId"] = json!(challenge);
                    // Persist the replacement before the service retires the old
                    // token. If its reply is lost, /me resolves the session ID.
                    let mut bytes = [0; 32];
                    if getrandom::fill(&mut bytes).is_err() { return Answer::unavailable(); }
                    let pending = Session { token: format!("kas_{}", encode(&bytes)), session_id: String::new(), recovered: true };
                    if !self.save_session(&file, &pending) { return Answer::unavailable(); }
                    body["token"] = json!(pending.token);
                }
            }
            request = request.json(&body);
        }
        let Ok(mut response) = request.send().await else {
            return Answer::unavailable();
        };
        let status = response.status().as_u16();
        let revision = response.headers().get(REVISION).and_then(|h| h.to_str().ok()).unwrap_or_default().to_owned();
        // (In front of the service, one asked too often says when to come back only here.)
        let retry_after = response.headers().get("retry-after").and_then(|after| after.to_str().ok()?.parse::<u64>().ok());
        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(part))
                    if bytes.len() + part.len() <= kuvo_wire::mail::MAX_PLAINTEXT / 2 =>
                {
                    bytes.extend(part)
                }
                Ok(None) => break,
                _ => return Answer::unavailable(),
            }
        }
        let mut value: Value = if bytes.is_empty() && status == 204 {
            json!({})
        } else {
            match serde_json::from_slice(&bytes) {
                Ok(value) => value,
                Err(_) => return Answer::unavailable(),
            }
        };
        if (self.setup)() != scope {
            return Answer::unavailable();
        }
        if status >= 400 {
            let reason = value["error"].as_str().unwrap_or("account_unavailable");
            if replacing && (400..500).contains(&status) {
                let _ = std::fs::remove_file(&file);
            }
            if reason == "signed_out" && !public {
                if self.retire(&scope).is_none() { return Answer::unavailable(); }
                if path == "me" {
                    return Answer::me_signed_out();
                }
            }
            if let Some(after) = retry_after && value.is_object() && value["retryAfterSeconds"].is_null() {
                value["retryAfterSeconds"] = json!(after);
            }
            return refusal(path, status, &value);
        }
        if path == "signin/verify" {
            let Some(token) = value
                .as_object_mut()
                .and_then(|fields| fields.remove("token"))
                .and_then(|v| v.as_str().map(str::to_owned))
            else {
                return Answer::unavailable();
            };
            let Some(session_id) = value["sessionId"].as_str().map(str::to_owned) else {
                return Answer::unavailable();
            };
            let saved = Session { token, session_id, recovered: replacing };
            if kuvo_protocol::conform_answer(&call.method, &call.path, status, &mut value, LENIENT).is_err() {
                return Answer::unavailable();
            }
            if !self.save_session(&file, &saved) {
                return Answer::unavailable();
            }
            let mut cache = self.cache(&scope);
            cache.holder = None;
            cache.answer = None;
            cache.refresh = true;
            self.remember(
                &mut cache,
                KnownAccount {
                    owner: self.owner().map(|key| encode(&key)),
                    epoch: None,
                    signed_in: Some(true), digest: None,
                    rows: None,
                },
            );
        }
        if recovering && path == "signin/start" && let Some(id) = value["challengeId"].as_str() {
            value["challengeId"] = json!(format!("recover:{id}"));
        }
        if path == "me" && let Some(mut pending) = session.clone()
            && pending.session_id.is_empty() && let Some(id) = value["sessionId"].as_str()
        {
            pending.session_id = id.to_owned();
            self.save_session(&file, &pending);
        }
        if status == 204
            && session
                .as_ref()
                .is_some_and(|s| path.strip_prefix("sessions/") == Some(&s.session_id))
        {
            let _ = std::fs::remove_file(&file);
            self.signed_out(&mut self.cache(&scope), self.peers.view().roster.here);
        }
        // The service may add fields: drop those the route doesn't list, keep checking the rest.
        if !payment_link(&call.path, status, &mut value)
            || kuvo_protocol::conform_answer(&call.method, &call.path, status, &mut value, LENIENT).is_err() {
            return Answer::unavailable();
        }
        if status == 200 && (path == "subscriptions" || changes_subscription(&call.method, &call.path)) {
            self.say_enrolled(&scope, path == "subscriptions", &mut value);
        }
        if status == 200 && path == "subscriptions"
            && self.apply_lookup(&scope, Lookup::Service { account, revision, list: Some(&value) }).is_none()
        {
            return Answer::unavailable();
        }
        if path == "holds" || path == "licence/checkout" || path.starts_with("holds/") || changes_subscription(&call.method, &call.path) {
            let mut cache = self.cache(&scope);
            if status == 201 { cache.checkout = Some(Instant::now()); }
            if path.starts_with("holds/") && value["state"] != "pending" { cache.checkout = None; }
            if value["state"] != "pending" || status == 201 {
                cache.refresh = true;
                self.changed.send_modify(|stamp| *stamp = stamp.wrapping_add(1));
            }
        }
        if status == 200 && changes_subscription(&call.method, &call.path) {
            let mut cache = self.cache(&scope);
            self.remember_plan_change(&mut cache, &value);
        }
        // Only a checkout here can open a place for a rented computer.
        if status == 201 && call.method == "POST" && path == "holds" && self.rental_enrollment_enabled()
            && let Some(hold) = value["id"].as_str()
        {
            if self.update_enrolled(&scope, |enrolled| enrolled.started(hold, chosen, kuvo_store::now_ms_u64())).is_none() {
                return Answer::unavailable();
            }
        }
        Answer { status, value }
    }

    /// What only the computer that lets them in knows of the rented computers in a subscriptions
    /// answer, said into it for every computer that asks: each one's name, given here the first time
    /// it's seen ("Sandbox", then "Sandbox 2"…, past every computer's name and every name given
    /// before), and the key it was invited with, which the service itself says only once it joined.
    /// `whole`: the answer lists all of them, so a name is free again once its rental is gone (its
    /// plan ended and its data window passed).
    fn say_enrolled(&self, scope: &Option<String>, whole: bool, value: &mut Value) {
        if !self.rental_enrollment_enabled() { return; }
        let rows = if whole { rentals_from(value) } else { rentals_of_subscription(value) };
        let Some(rows) = rows else { return };
        // Compare the full timestamp with the export deadline.
        let now = jiff::Timestamp::now();
        let view = self.peers.view();
        let enrolled = self.update_enrolled(scope, |enrolled| {
            let kept = (enrolled.names.len(), enrolled.keys.len());
            if whole {
                let listed = |id: &String| rows.iter().any(|rental| rental.id == *id && !awaiting_removal(rental, now));
                enrolled.names.retain(|id, _| listed(id));
                enrolled.keys.retain(|id, key| listed(id) || kuvo_wire::keys::decode_exact::<32>(key)
                    .is_some_and(|key| view.roster.member(&key).is_some()));
            }
            let mut news = kept != (enrolled.names.len(), enrolled.keys.len());
            for rental in rows.iter().filter(|rental| rental.state != RentalState::Ended) {
                if enrolled.names.contains_key(&rental.id) { continue; }
                let name = super::rental_shown::new_name(view.roster.members.iter().map(|member| member.name.as_str()).chain(enrolled.names.values().map(String::as_str)));
                enrolled.names.insert(rental.id.clone(), name);
                news = true;
            }
            news
        });
        let Some(enrolled) = enrolled else { return };
        if whole && enrolled.follows_rentals() {
            let mut cache = self.cache(scope);
            cache.removing = rows.iter().filter(|r| awaiting_removal(r, now) && !enrolled.erased.contains_key(&r.id))
                .map(|r| r.id.clone()).collect();
        }
        each_sandbox(value, |sandbox| {
            let Some(id) = sandbox["id"].as_str().map(str::to_owned) else { return };
            for (field, known) in [("name", &enrolled.names), ("computerKey", &enrolled.keys)] {
                if sandbox[field].is_null() && let Some(known) = known.get(&id) {
                    sandbox[field] = json!(known);
                }
            }
        });
    }

    async fn rental_call(&self, scope: &str, id: &str, tail: &str, body: Option<Value>) -> Option<Value> {
        let _lock = self.gate.lock().await;
        let view = self.rental_request(scope, id, tail, body).await?;
        if tail.is_empty() && view["revoke"] == true {
            self.record_rental(scope, id, &view, None, kuvo_store::now_ms_u64())?;
        }
        Some(view)
    }

    // The caller holds the account gate through the corresponding local change.
    async fn rental_request(&self, scope: &str, id: &str, tail: &str, body: Option<Value>) -> Option<Value> {
        if !id.starts_with("sbx_") || id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') { return None; }
        let scope = Some(scope.to_owned());
        if is_rental(&self.home) || self.owner() != self.peers.view().roster.here || (self.setup)() != scope { return None; }
        if tail.is_empty() && self.enrolled(&scope).erased.contains_key(id) {
            return Some(json!({"revoke":true}));
        }
        let session: Session = serde_json::from_slice(&std::fs::read(self.session_path(&scope)).ok()?).ok()?;
        let url = self.endpoint.as_ref()?.join(&format!("/v1/rentals/{id}{tail}")).ok()?;
        let mut request = match body { Some(body) => self.http.as_ref()?.post(url).json(&body), None => self.http.as_ref()?.get(url) };
        if tail.is_empty() && self.rental_enrollment_enabled() {
            request = request.header("kuvo-rental-cancel", scope.as_deref()?);
        }
        if let Some((name, value)) = self.main_computer(&scope) { request = request.header(name, value); }
        let response = request.bearer_auth(&session.token).send().await.ok()?;
        if tail == EXPORT_TAIL && response.status() == StatusCode::UNPROCESSABLE_ENTITY {
            return Some(json!({"error":"export_key_missing"}));
        }
        // A refused wake can be temporary. Read this rental afresh even
        // after revocation, which can precede erasure of the disk.
        let response = if tail == "/wake" {
            if response.status() != StatusCode::CONFLICT { return None; }
            let url = self.endpoint.as_ref()?.join(&format!("/v1/rentals/{id}")).ok()?;
            self.http.as_ref()?.get(url).bearer_auth(&session.token).send().await.ok()?
        } else {
            response
        };
        let mut response = response.error_for_status().ok()?;
        if (self.setup)() != scope || self.owner() != self.peers.view().roster.here { return None; }
        let mut bytes = zeroize::Zeroizing::new(Vec::new());
        while let Some(part) = response.chunk().await.ok()? {
            let limit = if tail == EXPORT_TAIL { 8 * 1024 * 1024 } else { 64 * 1024 };
            if bytes.len() + part.len() > limit { return None; }
            bytes.extend(part);
        }
        if (self.setup)() != scope || self.owner() != self.peers.view().roster.here { return None; }
        serde_json::from_slice(&bytes).ok()
    }

    /// Recover all admissions before recording an erasure. Both the
    /// binding and any pending removal must survive a failed unlink.
    fn record_rental(&self, scope: &str, id: &str, view: &Value,
        setup: Option<&kuvo_setup::SetupHandle>, now: u64) -> Option<Enrolled> {
        let scoped = Some(scope.to_owned());
        let hold = view["holdId"].as_str().filter(|_| view["setupId"] == scope);
        let key = view["computerKey"].as_str();
        let revoked = view["revoke"] == true;
        let saved = self.update_enrolled(&scoped, |enrolled| {
            let changed = if let (Some(setup), Some(hold), Some(key)) = (setup, hold, key) {
                enrolled.admissions(hold, id, key, now, |tag| setup.rental_admission(tag, scope))
            } else { false };
            if !revoked || enrolled.erased.contains_key(id) { return changed; }
            let bound = key.filter(|key| hold.is_some_and(|hold| enrolled.invited_for(hold, id, key)));
            // An export check has no setup view. Let enrollment look up
            // any missing binding before saving a keyless tombstone.
            if setup.is_none() && key.is_some() && bound.is_none() { return changed; }
            enrolled.erased.insert(id.to_owned(), bound.map(str::to_owned));
            true
        })?;
        if revoked && saved.erased.contains_key(id) { self.cache(&scoped).removing.remove(id); }
        Some(saved)
    }

    /// Recheck the buying setup and export window on renewal, just as on the first request.
    async fn export_manifest(&self, scope: &str, id: &str, unavailable: &'static str) -> Result<Value, kuvo_server::Refusal> {
        let unavailable = || kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, unavailable);
        let view = self.rental_call(scope, id, "", None).await.ok_or_else(unavailable)?;
        if view["setupId"] != scope || view["paid"] != false || view["revoke"] != false {
            return Err(kuvo_server::Refusal::new(StatusCode::CONFLICT, "This rental is not in its export window."));
        }
        let answer = self.rental_call(scope, id, EXPORT_TAIL, None).await.ok_or_else(unavailable)?;
        if answer["error"] == "export_key_missing" {
            return Err(kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "A key needed to open part of this sandbox is missing. No export was saved."));
        }
        Ok(answer)
    }

    async fn export_download(&self, scope: String, id: String, unavailable: &'static str) -> Result<super::rental_export::Download, kuvo_server::Refusal> {
        if self.export_owner(&scope) != self.peers.view().roster.here {
            return self.peer_download(scope, id).await
                .ok_or_else(|| kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, unavailable));
        }
        let manifest = self.export_manifest(&scope, &id, unavailable).await
            .inspect_err(|_| eprintln!("Sandbox export failed requesting its manifest"))?;
        let account = self.clone();
        super::rental_export::Download::new(manifest, move || {
            let (account, scope, id) = (account.clone(), scope.clone(), id.clone());
            async move { account.export_manifest(&scope, &id, unavailable).await.ok() }
        }).map_err(|_| {
            eprintln!("Sandbox export failed validating its manifest");
            kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, unavailable)
        })
    }

    /// A release box enrolls the rented computers its account has (the service makes them only
    /// once paid or granted). A debug box does only in scenarios that opt in.
    fn rental_enrollment_enabled(&self) -> bool {
        self.enabled() && (!cfg!(debug_assertions) || std::env::var_os("KUVO_TEST_RENTAL_BROKER").is_some())
    }

    // A forwarded setup request can outlive both the session and its
    // holder. Do not stall unrelated account operations while it waits.
    async fn ask_setup<'a, T>(
        &'a self, guard: tokio::sync::MutexGuard<'a, ()>, scope: &str, retry: &mut MainRetry,
        request: impl std::future::Future<Output = Result<T, kuvo_setup::Error>>,
    ) -> Option<(tokio::sync::MutexGuard<'a, ()>, T)> {
        let scoped = Some(scope.to_owned());
        let session = || serde_json::from_slice::<Session>(&std::fs::read(self.session_path(&scoped)).ok()?).ok();
        let before = session()?;
        let epoch = (self.epoch)();
        drop(guard);
        let Ok(answer) = request.await else {
            retry.failed(Instant::now());
            return None;
        };
        *retry = MainRetry::default();
        let guard = self.gate.lock().await;
        if (self.setup)() != scoped || (self.epoch)() != epoch
            || self.owner() != self.peers.view().roster.here || session()? != before
        {
            return None;
        }
        Some((guard, answer))
    }

    /// The main's existing installer flow is the authority for enrollment. The account service
    /// stores only an opaque, guest-key-encrypted offer and the matching membership confirmation.
    pub(super) fn follow_rental_enrollment(&self, setup: kuvo_setup::SetupHandle) {
        if self.enabled() { self.follow_owner(setup.clone()); }
        if !self.rental_enrollment_enabled() { return; }
        let account = self.clone();
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_secs(5));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut inspected = None;
            let mut wake = MainRetry::default();
            let mut offers = std::collections::BTreeMap::new();
            let mut retries = std::collections::BTreeMap::<String, MainRetry>::new();
            loop {
                timer.tick().await;
                let Some(scope) = (account.setup)() else { continue };
                let scoped = Some(scope.clone());
                // (Each time, and also while signed out or following another main: a place is used up
                // even by a computer that's removed soon after.)
                let view = account.peers.view();
                let member = |key: &str| kuvo_wire::keys::decode_exact::<32>(key).is_some_and(|key| view.roster.member(&key).is_some());
                let Some(enrolled) = account.update_enrolled(&scoped, |enrolled| {
                    enrolled.note_joined(|key| setup.rental_provisional(key, &scope) == Some(false))
                }) else { continue };
                if account.owner() != account.peers.view().roster.here || !account.session_path(&scoped).is_file() { continue; }
                // A sandbox took main while this computer was away and has stopped since (asleep, or
                // its plan ended): only it has what it wrote as main, so it's woken to hand main over.
                // (The service wakes an ended one only for that, while it's still kept.)
                if let Some(lapsed) = setup.main_lapsed_elsewhere()
                    && lapsed.setup == scope
                    && !wake.waiting(Some(lapsed.clone()), Instant::now())
                    && let Some(rental) = account.known_rentals().into_iter().flatten().find(|rental| {
                        matches!(&rental.computer_key, Some(kuvo_protocol::json::Nullable::Value(key)) if *key == lapsed.holder)
                    })
                {
                    wake.asked_to_wake(Instant::now());
                    let answer = account.rental_call(&scope, &rental.id, "/wake", Some(json!({"handover": true}))).await;
                    if answer.is_some_and(|view| {
                        view["phase"] == "deleted" && view["joined"] == true
                            && view["setupId"] == scope && view["computerKey"] == lapsed.holder
                    })
                        && let Err(error) = setup.rental_erased(lapsed).await
                    {
                        eprintln!("Remembering the erased sandbox: {error}");
                    }
                }
                if !enrolled.follows_rentals() { continue; }
                // Removal can outlive the credential or process that received the
                // irrevocable answer. Retry the local operation without another GET.
                for key in enrolled.erased.values().flatten().filter(|key| member(key)) {
                    if let Some(key) = kuvo_wire::keys::decode_exact::<32>(key) {
                        let _ = setup.rental_revoke(key, &scope).await;
                    }
                }
                let pending = {
                    let cache = account.cache(&scoped);
                    let Some(ServicePlans { revision, .. }) = &cache.answer else { continue };
                    // Acceptance may change only the revision. Keep the ordinary
                    // retry for an unanswered read, limited to pending removals.
                    let check = !cache.removing.is_empty() && inspected.as_ref().is_none_or(|(was, at): &(String, Instant)|
                        was != revision || at.elapsed() >= session_interval());
                    if check { inspected = Some((revision.clone(), Instant::now())); }
                    cache.known.rows.iter().flatten()
                        .filter(|r| r.state == RentalState::Starting || check && cache.removing.contains(&r.id))
                        .map(|r| r.id.clone()).collect::<Vec<_>>()
                };
                offers.retain(|id, _| pending.contains(id));
                retries.retain(|id, _| pending.contains(id));
                'rental: for id in pending {
                    let retry = retries.entry(id.clone()).or_default();
                    if retry.waiting((account.epoch)(), Instant::now()) { continue; }
                    let mut guard = account.gate.lock().await;
                    let Some(view) = account.rental_request(&scope, &id, "", None).await else { continue };
                    let now = kuvo_store::now_ms_u64();
                    let Some(enrolled) = account.record_rental(&scope, &id, &view, Some(&setup), now) else { continue };
                    // Only a computer this setup rented itself: the hold recorded which setup bought
                    // it, and this setup kept the hold. Another setup on the same account, or a
                    // service answering for rentals it never sold here, enrolls nothing.
                    let Some(hold) = view["holdId"].as_str().filter(|_| view["setupId"] == scope) else {
                        account.cache(&scoped).removing.remove(&id);
                        continue;
                    };
                    let Some(key) = view["computerKey"].as_str().and_then(kuvo_wire::keys::decode_exact::<32>) else { continue };
                    let public = encode(&key);
                    let invited = enrolled.invited_for(hold, &id, &public);
                    if view["revoke"] == true {
                        if invited && account.peers.view().roster.member(&key).is_some() {
                            let _ = setup.rental_revoke(key, &scope).await;
                        }
                        continue;
                    }
                    if view["paid"] != true || view["joined"] == true { continue; }
                    let epoch = (account.epoch)();
                    let refreshing = view["invitationUntil"].as_i64().is_some_and(|until| until > kuvo_store::now_ms());
                    let provisional = if account.peers.view().roster.member(&key).is_some() {
                        if !invited { continue; }
                        match setup.rental_provisional(&public, &scope) {
                            None => continue,
                            Some(false) => {
                                let Ok(activation) = setup.rental_activation(key, &scope).await else { continue };
                                let body = json!({"setupId":scope, "computerKey":public, "activation":activation});
                                let _ = account.rental_request(&scope, &id, "/joined", Some(body)).await;
                                continue;
                            }
                            Some(true) => true,
                        }
                    } else { false };
                    if view["phase"] == "checking_join" {
                        // The original recipient may have issued an offer
                        // before disappearing with the only local binding.
                        // Only the main can verify that no guest got in.
                        if !invited && !enrolled.open(hold, now) { continue; }
                        let cancel = setup.cancel_rental_offer(key, &scope, !invited);
                        let Some((relocked, true)) = account.ask_setup(guard, &scope, retry, cancel).await else { continue };
                        guard = relocked;
                        if invited {
                            let mut cancelled = None;
                            let saved = account.update_enrolled(&scoped, |enrolled| {
                                cancelled = enrolled.cancelled(hold, &id, &public);
                                cancelled == Some(true)
                            });
                            if saved.is_none() || cancelled.is_none() { continue; }
                        } else if !account.enrolled(&scoped).open(hold, now) { continue; }
                        // Also covers a claim that failed before we gave it
                        // any invitation. In that case no place was released.
                        let _ = account.rental_request(&scope, &id, "/bind", Some(json!({"setupId":scope,"computerKey":public,"cancelled":true}))).await;
                        drop(guard);
                        continue;
                    } else if provisional {
                        if refreshing && offers.get(&id) == Some(&(key, epoch)) { continue; }
                    } else {
                        if refreshing && !(invited && enrolled.needs_offer(hold, &public, epoch)) { continue; }
                        // Paid isn't enough: only a place a checkout here opened, saved as taken
                        // before the offer exists.
                        for expired in enrolled.expired(hold, &public, now) {
                            let Some(old) = kuvo_wire::keys::decode_exact::<32>(&expired) else { continue };
                            let cancel = setup.cancel_rental_offer(old, &scope, false);
                            let Some((relocked, cancelled)) = account.ask_setup(guard, &scope, retry, cancel).await else { continue 'rental };
                            guard = relocked;
                            if !cancelled { continue; }
                            account.update_enrolled(&scoped, |here| here.release_expired(hold, &expired, now));
                            break;
                        }
                        let mut place = false;
                        let saved = account.update_enrolled(&scoped, |enrolled| {
                            place = enrolled.reserve(hold, &id, &public, now, if refreshing { None } else { epoch });
                            place
                        });
                        if saved.is_none() || !place { continue; }
                    }
                    let name = enrolled.names.get(&id).cloned();
                    let Some(place) = account.enrolled(&scoped).place(hold, &public) else { continue };
                    let offer = setup.rental_offer(key, &scope, name, place.clone());
                    if let Some((_guard, (invitation, expiry))) = account.ask_setup(guard, &scope, retry, offer).await {
                        // A delivery, erasure or activation could have used
                        // the place while the main was answering.
                        let current = account.enrolled(&scoped);
                        if epoch != (account.epoch)() || current.erased.contains_key(&id)
                            || !current.invited_for(hold, &id, &public)
                            || current.place(hold, &public).as_ref() != Some(&place)
                        { continue; }
                        let mut body = json!({
                            "setupId":scope, "computerKey":public, "invitation":invitation, "invitationUntil":expiry
                        });
                        if provisional { body["resume"] = json!(true); }
                        if account.rental_request(&scope, &id, "/bind", Some(body)).await.is_some() {
                            offers.insert(id, (key, epoch));
                            if refreshing && !provisional && let Some(epoch) = epoch {
                                account.update_enrolled(&scoped, |here| here.bound(hold, &public, epoch));
                            }
                        }
                    }
                }
            }
        });
    }

    pub fn enabled(&self) -> bool {
        self.endpoint.is_some()
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }

    // Called on a read or by the open Computers stream's timer, never waiting for network.
    // A failed refresh is not a sign-out. A cached list belongs only to its accepted setup.
    pub fn rentals(&self) -> Option<Vec<Rental>> {
        let rows = self.known_rentals()?;
        Some(self.said(rows))
    }

    /// What a client draws of each rented computer, said here (`rental_shown`).
    fn said(&self, mut rows: Vec<Rental>) -> Vec<Rental> {
        let view = self.peers.view();
        for rental in &mut rows {
            // (Known since it was invited: a computer's key only once it's in the setup here.)
            if matches!(&rental.computer_key, Some(kuvo_protocol::json::Nullable::Value(key)) if listed_name(&view.roster, key).is_none()) {
                rental.computer_key = Some(kuvo_protocol::json::Nullable::Null(kuvo_protocol::json::Null));
            }
        }
        let scope = (self.setup)();
        let given = self.enrolled(&scope).names;
        let exports_here = self.export_offer(scope.as_deref());
        let availability = self.availability_for(&rows);
        let on_sale = |plan: &str| availability.as_ref().map(|available| available["sales"] == "open"
            && available["plans"].as_array().is_some_and(|plans| plans.iter().any(|p| p["id"] == plan && p["available"] == true)));
        let plan_name = |plan: &str| super::rental_shown::plan_name(availability.as_ref(), plan);
        let listed = |key: &str| listed_name(&view.roster, key);
        let said = super::rental_shown::Said {
            // Rental presentation takes a full timestamp for calendar and deadline calculations.
            now: jiff::Timestamp::now(),
            zone: jiff::tz::TimeZone::system(),
            listed: &listed,
            given: &|id| given.get(id).cloned(),
            exports_here,
            resubscribe: &on_sale,
            plan_name: &plan_name,
            price: &|plan, billing| availability.as_ref().and_then(|available| super::rental_shown::price(available, plan, billing)),
            cost: &|plan, billing| availability.as_ref().and_then(|available| super::rental_shown::cost(available, plan, billing)),
            includes_licence: &|plan| availability.as_ref()?["plans"].as_array()?.iter().find(|p| p["id"] == plan)?["includesLicence"].as_bool(),
            export: &|id| self.exports.shown(id),
        };
        let running: Vec<(String, String, bool)> = rows.iter().filter(|rental| super::rental_shown::runs(rental))
            .map(|rental| (rental.id.clone(), rental.subscription_id.clone(), super::rental_shown::goes_on(rental))).collect();
        for rental in &mut rows {
            let others = running.iter().filter(|(id, subscription, _)| *id != rental.id && *subscription == rental.subscription_id);
            let others = super::rental_shown::Others { running: others.clone().count(), going_on: others.filter(|(.., goes_on)| *goes_on).count() };
            super::rental_shown::say(rental, others, &said);
        }
        rows
    }

    /// Refresh on demand after ten minutes or when another plan ends.
    fn availability_for(&self, rows: &[Rental]) -> Option<Value> {
        if rows.is_empty() { return None; }
        let ended: Vec<String> = rows.iter().filter(|rental| rental.state == RentalState::Ended).map(|rental| rental.id.clone()).collect();
        let mut known = self.availability.lock().expect("availability");
        let lifetime = session_interval() * 2;
        let stale = known.as_ref().is_none_or(|(at, _, was)| at.elapsed() >= lifetime || *was != ended);
        if stale {
            // (Marked read now, so only one read is under way; what it said is kept meanwhile
            // unless another plan ended since, when it may no longer be true.)
            let kept = known.as_ref().filter(|(_, _, was)| *was == ended).map(|(_, value, _)| value.clone());
            *known = Some((Instant::now(), kept.clone().unwrap_or(Value::Null), ended));
            let account = self.clone();
            tokio::spawn(async move {
                let answer = account.call(Call { method: "GET".into(), path: "kuvo/account/availability".into(), body: None }).await;
                if answer.status == 200 {
                    account.remember_availability(answer.value);
                } else if let Some((at, _, _)) = account.availability.lock().expect("availability").as_mut() {
                    // (Not read: asked again in a minute, not ten.)
                    *at = Instant::now().checked_sub(lifetime * 9 / 10).unwrap_or(*at);
                }
            });
            return kept.filter(|value| !value.is_null());
        }
        known.as_ref().map(|(_, value, _)| value.clone()).filter(|value| !value.is_null())
    }

    /// How many sandboxes the account rents now, where that's known: none signed out.
    fn rented(&self, scope: &Option<String>) -> Option<u64> {
        let cache = self.cache(scope);
        match cache.known.signed_in {
            Some(false) => Some(0),
            Some(true) => cache.known.rows.as_ref().map(|rows| rows.iter().filter(|rental| rental.state != RentalState::Ended).count() as u64),
            None => None,
        }
    }

    /// Account and Computers use the same setup names, including after a rename.
    fn say_subscriptions(&self, value: &mut Value) {
        let view = self.peers.view();
        let given = self.enrolled(&(self.setup)()).names;
        let availability = self.availability.lock().expect("availability").as_ref().map(|(_, value, _)| value.clone());
        let mut say = |subscription: &mut Value| {
            let granted = subscription["granted"] == true;
            super::rental_shown::say_paid(subscription, availability.as_ref());
            let describe = |sandbox: &mut Value| {
                if let Some(name) = sandbox["computerKey"].as_str().and_then(|key| listed_name(&view.roster, key))
                    .or_else(|| sandbox["name"].as_str().map(str::to_owned))
                    .or_else(|| given.get(sandbox["id"].as_str()?).cloned())
                {
                    sandbox["name"] = json!(name);
                }
                // (As in the list of computers: `said`.)
                if sandbox["computerKey"].as_str().is_some_and(|key| listed_name(&view.roster, key).is_none()) {
                    sandbox["computerKey"] = Value::Null;
                }
                if granted {
                    let plan = sandbox["plan"].as_str().unwrap_or_default();
                    let name = super::rental_shown::plan_name(availability.as_ref(), plan);
                    sandbox["grant"] = json!(super::rental_shown::grant(name.as_deref()));
                }
            };
            sandboxes_of(subscription).for_each(describe);
        };
        match value["subscriptions"].as_array_mut() {
            Some(subscriptions) => subscriptions.iter_mut().for_each(&mut say),
            None => say(value),
        }
    }

    fn remember_availability(&self, value: Value) {
        let changed = {
            let mut known = self.availability.lock().expect("availability");
            let ended = known.as_ref().map(|(_, _, ended)| ended.clone()).unwrap_or_default();
            known.replace((Instant::now(), value.clone(), ended)).is_none_or(|(_, was, _)| was != value)
        };
        if changed { self.changed.send_modify(|stamp| *stamp = stamp.wrapping_add(1)); }
    }

    // The directory only says that an answer changed. Use the existing call to
    // get the rows and their digest together. No remote clock orders answers.
    pub(super) fn follow_plans(&self, peers: Arc<kuvo_peers::setup_lists::ResidentPeers>) {
        let account = self.clone();
        let mut directory = peers.reader();
        let mut changes = self.subscribe();
        tokio::spawn(async move {
            // Group chats and Insights need the same first reading as Computers,
            // even when looking up the holder takes time.
            if let Some(rows) = account.known_rentals() {
                peers.rental_plans(super::rental::plans(&rows)).await;
            }
            // A route is usable only together with the holder it resolved to.
            let mut following: Option<Following> = None;
            loop {
                let scope = (account.setup)();
                let view = directory.view();
                let here = view.roster.here;
                let route = account.plan_route(&scope, &view);
                let owner = route.owner;
                let saved = account.session_path(&scope).exists() && !is_rental(&account.home);
                let mut retry = false;
                if saved {
                    following = None;
                } else if following.as_ref().is_none_or(|last| last.route != route) {
                    {
                        let mut cache = account.cache(&scope);
                        cache.legacy = false;
                        cache.answer = None;
                    }
                    let source = if let [(candidate, false)] = route.candidates.as_slice() && Some(*candidate) == owner {
                        // The default holder can answer over the relay even when
                        // this member cannot reach the account service itself.
                        account.cache(&scope).holder = Some((Instant::now(), owner));
                        owner
                    } else if let Some(id) = scope.as_deref() {
                        match account.lookup_holder(&scope, id).await {
                            Some(holder) if (account.setup)() == scope && !account.session_path(&scope).exists() => {
                                if holder.is_none() && (owner == here || owner.is_none() || route.away) {
                                    account.signed_out(&mut account.cache(&scope), owner);
                                }
                                holder.or(owner)
                            }
                            _ => None,
                        }
                    } else { None };
                    retry = scope.is_some() && source.is_none();
                    following = source.map(|holder| Following { route: route.clone(), holder, seen: None });
                }
                let source = following.as_ref().map(|last| last.holder);
                let legacy = !saved && route.candidates.iter().any(|(key, old)| *old &&
                    (source == Some(*key) || source.is_none_or(|s| view.away(&s))));
                account.cache(&scope).legacy = legacy;
                let known = account.cache(&scope).known.clone();
                let local = owner == here && (saved && account.cache(&scope).answer.is_some()
                    || !saved && source == here && known.signed_in == Some(false));
                let hint = if local { known.digest.clone() } else { None };
                peers.plan_hint(hint).await;
                let needed = following.as_mut().and_then(|last| {
                    let hint = view.plan_hints.get(&last.holder)?;
                    if last.seen.as_ref() == Some(hint) { return None; }
                    last.seen = Some(hint.clone());
                    (known.digest.as_ref() != Some(hint)).then_some(last.holder)
                });
                if !legacy && let Some(key) = needed.filter(|key| Some(*key) != here && !view.away(key)) {
                    let call = Call { method: "GET".into(), path: LIST.into(), body: None };
                    let answer = account.forward(&call, scope.clone(), key, true).await;
                    if answer.status != 200 {
                        following = None;
                        retry = true;
                    }
                }
                let rows = account.known_rentals().unwrap_or_default();
                peers.rental_plans(super::rental::plans(&rows)).await;
                tokio::select! {
                    result = directory.changed() => if result.is_err() { break },
                    result = changes.changed() => if result.is_err() { break },
                    _ = tokio::time::sleep(Duration::from_secs(10)), if legacy || retry => {},
                }
            }
        });
    }

    fn known_rentals(&self) -> Option<Vec<Rental>> {
        let scope = (self.setup)();
        let mut cache = self.cache(&scope);
        let rows = cache.known.rows.clone();
        if !self.enabled()
            || !cache.legacy
            || cache.fetching
            || cache
                .legacy_attempt
                .is_some_and(|at| at.elapsed() < refresh_after(cache.known.signed_in))
        {
            return rows;
        }
        cache.fetching = true;
        cache.legacy_attempt = Some(Instant::now());
        let account = self.clone();
        tokio::spawn(async move {
            account.call(Call { method: "GET".into(), path: LIST.into(), body: None }).await;
            let mut cache = account.cache.lock().expect("account cache");
            if cache.scope == scope {
                cache.fetching = false;
            }
        });
        rows
    }
}

/// How soon the rented computers are read again. A setup known to be signed out has none, so it
/// asks seldom: most never sign in, and each read can mail the main computer or the service.
fn refresh_after(signed_in: Option<bool>) -> Duration {
    match signed_in {
        Some(false) => Duration::from_secs(300),
        _ => Duration::from_secs(1),
    }
}

fn account_mail(field: &str, value: Value) -> Envelope {
    let mut fields = serde_json::Map::new();
    fields.insert("at".into(), json!(kuvo_peers::setup_lists::system_clock()));
    fields.insert(field.into(), value);
    Envelope(fields)
}

fn resolution(scope: &str, turn: u64) -> Envelope {
    account_mail("rentalResolve", json!({"setup":scope, "turn":turn}))
}

fn settlement(scope: &str, turn: u64, accepted: bool) -> Envelope {
    account_mail("rentalSettled", json!({"setup":scope, "turn":turn, "accepted":accepted}))
}

fn transfer_mail(scope: &str, session: Option<&Session>, places: Option<Handover>, checkout_age: Option<u64>) -> Envelope {
    let mut entry = json!({"setup":scope});
    if let Some(session) = session { entry["session"] = json!(session); }
    if let Some(places) = places {
        entry["rentals"] = places.mail();
        if let Some(age) = checkout_age {
            entry["checkoutAge"] = json!(age);
        }
    }
    account_mail("accountTransfer", entry)
}

fn transfer_receipt(scope: &str, session: Option<&Session>, turn: Option<u64>) -> Envelope {
    let mut receipt = json!({"setup":scope});
    if let Some(session) = session { receipt["sessionId"] = json!(session.session_id); }
    if let Some(turn) = turn { receipt["rentals"] = json!(turn); }
    account_mail("accountTransferred", receipt)
}

/// The app's answer for a refusal from the service: its code, the words for it, and only the
/// known nonsecret diagnostic fields. `path` is what was asked, under `kuvo/account/`.
fn refusal(path: &str, status: u16, value: &Value) -> Answer {
    let reason = value["error"].as_str().unwrap_or("account_unavailable");
    let mut answer = Answer::error(status, reason, account_message(path, reason));
    if let Some(seconds) = value["retryAfterSeconds"].as_u64() {
        answer.value["retryAfterSeconds"] = json!(seconds);
    }
    if let Some(attempts) = value["attemptsLeft"].as_u64() {
        answer.value["attemptsLeft"] = json!(attempts);
    }
    answer
}

fn account_message(path: &str, reason: &str) -> &'static str {
    match reason {
        // (Refused before anything was charged.)
        "sold_out" if path.ends_with("/change") => "There isn’t room for a bigger plan right now. The plan stays as it is, and you weren’t charged.",
        "sales_paused" if path.ends_with("/change") => "Bigger plans aren’t on sale right now. The plan stays as it is, and you weren’t charged.",
        // (Its waitlist is for sandboxes.)
        "sales_paused" if path == "licence/checkout" => "The work licence isn’t on sale right now.",
        "account_mismatch" => "Use the email address for the Kuvo Account on your other computer.",
        "signed_out" => "Sign in to Kuvo Account first.",
        "sold_out" => "That plan is sold out. You can join the waitlist.",
        "sales_paused" => "It isn’t on sale right now. You can join the waitlist.",
        "wrong_code" => "That code doesn't match. Try again.",
        "code_expired" => "That code expired. Request a new one.",
        "code_recently_sent" => "A code was just sent. Check your email.",
        "invalid_email" => "Enter a valid email address.",
        "human_check_failed" => "Please complete the check in your browser.",
        "licence_active" => "You already have a work licence.",
        "payments_unavailable" => "Payment isn't available right now. Try again later.",
        // (Or a service from before one could be cancelled by itself.)
        "not_found" if is_cancel_of_one(path) => "This sandbox can’t be cancelled by itself right now, and nothing was cancelled. Try again later.",
        "several_sandboxes" if path.ends_with("/change") => "Several sandboxes are billed together, so their plan changes together. Update Kuvo to change it. The plan stays as it is, and you weren’t charged.",
        "several_sandboxes" => "Several sandboxes are billed together. Update Kuvo to cancel one of them.",
        "sandbox_limit" => "You’ve reached your sandbox limit.",
        // (From a service before reservations: a new checkout takes the open one's place since.)
        "hold_open" => "You already have a checkout open. Finish it in your browser, or try again in an hour.",
        "too_many_holds" => "You’ve started too many checkouts in a short time. Try again later.",
        _ => "Kuvo Account couldn’t complete that request. Try again.",
    }
}

fn payment_link(path: &str, status: u16, value: &mut Value) -> bool {
    if !(200..300).contains(&status) { return true; }
    let field = match path {
        // A grant opens no browser. The service supplies a return URL instead of a payment link.
        "kuvo/account/holds" if value["state"] == "paid" => {
            value["checkoutUrl"] = json!("");
            return true;
        }
        "kuvo/account/holds" | "kuvo/account/licence/checkout" => "checkoutUrl",
        "kuvo/account/billing/portal" => "url",
        _ => return true,
    };
    let Some(url) = value[field].as_str().and_then(|text| reqwest::Url::parse(text).ok()) else { return false };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || url.port().is_some()
        || !matches!(url.host_str(), Some("creem.io" | "www.creem.io" | "checkout.creem.io"))
    {
        return false;
    }
    value[field] = json!(url.as_str());
    true
}

/// An answer the owning computer sent back. On another version it may list fields this one
/// doesn't know: drop them, as from the service. One that doesn't fit is passed on as it came.
fn forwarded(call: &Call, mut answer: Answer) -> Answer {
    if !payment_link(&call.path, answer.status, &mut answer.value) { return Answer::unavailable(); }
    if answer.status == 400 && answer.value["reason"] == "invalid_request" && is_cancel_of_one(&call.path) {
        // (It doesn't know the route.)
        answer.value["message"] = json!("Update Kuvo on your main computer to cancel one of several sandboxes. Nothing was cancelled.");
    }
    if answer.status == 400 && answer.value["reason"] == "invalid_request" && call.body.as_ref().is_some_and(|body| body.get("sandboxes").is_some()) {
        // (Nor that a change can name those it's for.)
        answer.value["message"] = json!("Update Kuvo on your main computer to change the plan of several sandboxes. Nothing was changed, and you weren’t charged.");
    }
    if answer.status < 400 {
        let mut known = answer.value.clone();
        if kuvo_protocol::conform_answer(&call.method, &call.path, answer.status, &mut known, LENIENT).is_ok() {
            answer.value = known;
        }
    }
    answer
}

fn is_cancel_of_one(path: &str) -> bool {
    path.contains("/sandboxes/") && path.ends_with("/cancel")
}

/// A change or a cancellation: its answer is how the subscription stands since.
fn changes_subscription(method: &str, path: &str) -> bool {
    method == "POST" && path.starts_with("kuvo/account/subscriptions/") && (path.ends_with("/change") || path.ends_with("/cancel"))
}

/// Disappearance of the export window starts a check. Only revoke from the
/// rental itself ends it, even when the subscription never changes again.
fn awaiting_removal(rental: &Rental, now: jiff::Timestamp) -> bool {
    rental.state == RentalState::Ended && rental.saving_files != Some(true)
        && !matches!(&rental.export_until, Some(kuvo_protocol::json::Nullable::Value(until))
            if until.parse::<jiff::Timestamp>().is_ok_and(|until| until > now))
}

fn listed_name(roster: &kuvo_peers::directory::Roster, key: &str) -> Option<String> {
    let key = kuvo_wire::keys::decode_exact::<32>(key)?;
    if roster.here == Some(key) { Some(roster.name.clone()) }
    else { roster.member(&key).map(|member| member.name.clone()) }
}

/// Every sandbox a subscription's answer says, its first (`sandbox`) also in the list of all.
fn sandboxes_of(subscription: &mut Value) -> impl Iterator<Item = &mut Value> {
    subscription.as_object_mut().into_iter().flatten().filter(|(field, _)| matches!(field.as_str(), "sandbox" | "sandboxes"))
        .flat_map(|(_, said)| match said {
            Value::Array(listed) => listed.iter_mut().collect(),
            one => vec![one],
        })
        .filter(|sandbox| sandbox.is_object())
}

/// The same for all of them, in a list of subscriptions or one.
fn each_sandbox(answer: &mut Value, mut say: impl FnMut(&mut Value)) {
    if answer["subscriptions"].is_array() {
        answer["subscriptions"].as_array_mut().into_iter().flatten().flat_map(sandboxes_of).for_each(say);
    } else {
        sandboxes_of(answer).for_each(&mut say);
    }
}

fn rentals_from(answer: &Value) -> Option<Vec<Rental>> {
    let mut rentals = Vec::new();
    for sub in answer["subscriptions"].as_array().into_iter().flatten().filter(|sub| !sub["sandbox"].is_null()) {
        rentals.extend(rentals_of_subscription(sub)?);
    }
    Some(rentals)
}

/// Every sandbox a subscription bills (`sandboxes`: one checkout can buy several), or its one
/// `sandbox` from a service before that.
fn rentals_of_subscription(sub: &Value) -> Option<Vec<Rental>> {
    match sub["sandboxes"].as_array().filter(|listed| !listed.is_empty()) {
        Some(listed) => listed.iter().map(|sandbox| rental_of(sub, sandbox)).collect(),
        None => Some(vec![rental_from_subscription(sub)?]),
    }
}

/// The rows as another computer takes them. Released ones read them strictly, so what they don't
/// know stays here (each says a price only where it knows one).
fn rows_for_peers(rows: &Option<Vec<Rental>>) -> Option<Vec<Rental>> {
    let mut rows = rows.clone();
    for rental in rows.iter_mut().flatten() {
        rental.resumes_on_grant = None;
    }
    rows
}

fn rental_from_subscription(sub: &Value) -> Option<Rental> {
    rental_of(sub, &sub["sandbox"])
}

fn rental_of(sub: &Value, sandbox: &Value) -> Option<Rental> {
    let mut rental = sandbox.as_object()?.clone();
    rental.insert("subscriptionId".into(), sub["id"].clone());
    rental.insert("renews".into(), sub["periodEnd"].clone());
    rental.insert("status".into(), sub["status"].clone());
    // (Cancelled by itself: the subscription's status and renewal are the others'.)
    if let Some(ends) = rental.remove("endsAt").filter(Value::is_string) {
        rental.insert("renews".into(), ends);
        rental.insert("status".into(), json!(if sandbox["state"] == "ended" { "canceled" } else { "scheduled_cancel" }));
    }
    if let Some(granted) = sub.get("granted").filter(|granted| granted.is_boolean()) {
        rental.insert("granted".into(), granted.clone());
    }
    serde_json::from_value(Value::Object(rental)).ok()
}

/// How long after each try that didn't reach the service the next one waits: then it's let go.
const HEARD_AGAIN: [Duration; 4] = [Duration::from_secs(30), Duration::from_secs(120), Duration::from_secs(600), Duration::from_secs(1800)];

/// Sends how a buyer heard about Kuvo, again for a while where the service can't be reached. It
/// counts one purchase's answer once, so a try whose reply was lost can go again. Kept nowhere: a
/// box that stops meanwhile drops it.
async fn say_heard<F: Future<Output = Answer>>(send: impl Fn() -> F) {
    for wait in HEARD_AGAIN.map(Some).into_iter().chain([None]) {
        let status = send().await.status;
        let Some(wait) = wait.filter(|_| status >= 500 || status == 429) else { return };
        tokio::time::sleep(wait).await;
    }
}

fn route<R: RouteSpec>(registry: &mut Registry, account: &Account) {
    let account = account.clone();
    registry.register::<R, _, _>(Access::Desktop, move |call| {
        let account = account.clone();
        async move {
            let body = if R::ROUTE.body.is_some() {
                serde_json::from_slice(&call.request.body).ok()
            } else {
                None
            };
            let scope = (account.setup)();
            let asked = Call { method: R::ROUTE.method.into(), path: call.request.path.clone(), body };
            let answer = if asked.method == "DELETE" && asked.path.starts_with("kuvo/account/holds/") {
                // (An app that quits lets its checkout go and doesn't wait: its spot is given back all the same.)
                let account = account.clone();
                tokio::spawn(async move { account.call(asked).await }).await.unwrap_or_else(|_| Answer::unavailable())
            } else if asked.path.ends_with("/heard") {
                // (Nobody waits for it, or hears that it didn't go.)
                if !Account::valid(&asked) {
                    return Ok(RouteReply::forwarded(Answer::error(400, "invalid_request", "That isn't an account request.").reply()));
                }
                tokio::spawn(async move { say_heard(|| account.call(asked.clone())).await });
                return Ok(RouteReply::forwarded(Answer { status: 204, value: Value::Null }.reply()));
            } else {
                account.call(asked).await
            };
            if answer.status == 200 && call.request.path == "kuvo/account/availability" && (account.setup)() == scope {
                account.remember_availability(answer.value.clone());
            }
            let rented = (call.request.path == "kuvo/account/availability").then(|| account.rented(&scope)).flatten();
            // (A checkout asked about every few seconds changes no list until it's paid.)
            let waits = R::ROUTE.method == "GET" && call.request.path.starts_with("kuvo/account/holds/") && answer.value["state"] != "paid";
            if answer.status < 400 && !waits {
                account.known_rentals();
            }
            let mut answer = answer;
            if answer.status == 200 && (call.request.path == "kuvo/account/subscriptions" || changes_subscription(R::ROUTE.method, &call.request.path)) {
                account.say_subscriptions(&mut answer.value);
            }
            if answer.status == 200 && call.request.path == "kuvo/account/availability" {
                super::rental_shown::say_plans(&mut answer.value, rented);
            }
            Ok(RouteReply::forwarded(answer.reply()))
        }
    });
}

pub fn register(registry: &mut Registry, account: &Account) {
    macro_rules! routes { ($($route:ident),+ $(,)?) => { $(route::<$route::Spec>(registry, account);)+ } }
    routes!(
        get_kuvo_account_availability,
        post_kuvo_account_signin_start,
        post_kuvo_account_signin_verify,
        get_kuvo_account_me,
        get_kuvo_account_sessions,
        delete_kuvo_account_sessions_id,
        post_kuvo_account_holds,
        get_kuvo_account_holds_id,
        delete_kuvo_account_holds_id,
        post_kuvo_account_holds_id_heard,
        get_kuvo_account_subscriptions,
        post_kuvo_account_subscriptions_id_change,
        post_kuvo_account_subscriptions_id_cancel,
        post_kuvo_account_subscriptions_id_sandboxes_sandbox_cancel,
        post_kuvo_account_billing_portal,
        get_kuvo_account_licence,
        post_kuvo_account_licence_checkout,
        post_kuvo_account_waitlist,
        delete_kuvo_account_waitlist,
    );
    register_export_file(registry, account);
    let account = account.clone();
    registry.register::<post_kuvo_account_rentals_id_export::Spec, _, _>(Access::LocalApp, move |call| {
        let account = account.clone();
        async move {
            const UNAVAILABLE: &str = "The snapshot export is not available right now.";
            let unavailable = || kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
            let scope = (account.setup)().ok_or_else(unavailable)?;
            let id = call.param("id").unwrap_or_default().to_owned();
            let download = account.export_download(scope, id, UNAVAILABLE).await?;
            // (`generations`: the files it holds, named for the archives the route first had.)
            let (path, generations) = download.save(&account.home, call.cancel).await.map_err(export_failure)?;
            Ok(RouteReply::json::<200>(serde_json::from_value(json!({"path":path,"generations":generations})).map_err(|_| unavailable())?))
        }
    });
}

/// The account service's export of a rental, in the provider-neutral shape `rental_export` reads
/// (its `MANIFEST_FORMAT`).
pub(super) const EXPORT_TAIL: &str = "/export?format=chunks-v2";

fn export_failure(error: std::io::Error) -> kuvo_server::Refusal {
    let reason = if error.kind() == std::io::ErrorKind::StorageFull {
        "There isn’t enough space for the export. Free some space and try again."
    } else {
        "Part of the sandbox couldn’t be opened or verified. No export was saved."
    };
    kuvo_server::Refusal::new(StatusCode::SERVICE_UNAVAILABLE, reason)
}

/// A plan-ended rental's export as one stream, which an app on this computer saves to the file its
/// user picked; then what it saved, checked; and cancelling it.
fn register_export_file(registry: &mut Registry, account: &Account) {
    let refused = |status: StatusCode, message: &str| kuvo_server::Refusal::new(status, message);
    let opened = account.clone();
    registry.register::<get_kuvo_account_rentals_id_export_file::Spec, _, _>(Access::LocalApp, move |call| {
        let account = opened.clone();
        async move {
            const UNAVAILABLE: &str = "The export isn’t available right now. Try again.";
            let unavailable = || refused(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE);
            let scope = (account.setup)().ok_or_else(unavailable)?;
            let id = call.param("id").unwrap_or_default().to_owned();
            if !id.starts_with("sbx_") || id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err(refused(StatusCode::CONFLICT, "This rental is not in its export window."));
            }
            // (Taken before the first wait, so two at once can't both begin.)
            let mut reserved = account.exports.reserve(&id).ok_or_else(|| refused(StatusCode::CONFLICT, "This export is under way already."))?;
            let download = account.export_download(scope, id, UNAVAILABLE).await?;
            let space = call.request.headers.get("x-kuvo-export-space").and_then(|h| h.to_str().ok()).and_then(|s| s.parse().ok());
            let archive = account.exports.prepare(&mut reserved, download, &account.home, space).await.map_err(export_failure)?;
            let total = archive.total();
            let mut reply = RouteReply::stream::<200>("application/x-tar", account.exports.stream(reserved, archive));
            reply.headers_mut().insert(http::header::CONTENT_LENGTH, total.into());
            reply.headers_mut().insert("x-kuvo-export-bytes", total.into());
            Ok(reply)
        }
    });
    let saved = account.clone();
    registry.register::<post_kuvo_account_rentals_id_export_saved::Spec, _, _>(Access::LocalApp, move |call| {
        let account = saved.clone();
        async move {
            let body: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
            let bytes = body["bytes"].as_u64().unwrap_or(u64::MAX);
            let path = body["path"].as_str().map(str::to_owned);
            let shown = account.exports.saved(call.param("id").unwrap_or_default(), bytes, path)
                .ok_or_else(|| refused(StatusCode::CONFLICT, "No export of it is under way."))?;
            Ok(RouteReply::json::<200>(serde_json::from_value(serde_json::to_value(shown).unwrap_or_default()).map_err(|_| refused(StatusCode::CONFLICT, "No export of it is under way."))?))
        }
    });
    let cancelled = account.clone();
    registry.register::<delete_kuvo_account_rentals_id_export::Spec, _, _>(Access::LocalApp, move |call| {
        let account = cancelled.clone();
        async move {
            if !account.exports.cancel(call.param("id").unwrap_or_default()) {
                return Err(refused(StatusCode::CONFLICT, "No export of it is under way."));
            }
            Ok(RouteReply::bytes::<204>("application/octet-stream", Vec::new()))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{Answer, Call, awaiting_removal, endpoint, forwarded, refresh_after, rental_from_subscription, rentals_from};
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn a_handover_wake_backs_off_only_for_the_same_lapsed_grant() {
        let mut retry = super::MainRetry::default();
        let mut now = std::time::Instant::now();
        for seconds in [120, 240, 480, 960, 1800, 1800] {
            assert!(!retry.waiting(Some(5), now));
            retry.asked_to_wake(now);
            now += Duration::from_secs(seconds);
            assert!(retry.waiting(Some(5), now - Duration::from_millis(1)));
        }
        assert!(!retry.waiting(Some(6), now - Duration::from_secs(100)));
    }

    #[test]
    fn an_unavailable_main_is_asked_less_and_less_until_the_term_changes() {
        let mut retry = super::MainRetry::default();
        let mut now = std::time::Instant::now();
        for seconds in [10, 20, 40, 80, 160, 300, 300] {
            assert!(!retry.waiting(Some(5), now));
            retry.failed(now);
            now += Duration::from_secs(seconds);
            assert!(retry.waiting(Some(5), now - Duration::from_millis(1)));
        }
        assert!(!retry.waiting(Some(6), now - Duration::from_secs(100)));
    }

    #[test]
    fn handing_over_an_account_only_carries_current_rentals() {
        use super::{Enrolled, Session, encode, transfer_mail, transfer_receipt};
        use sha2::{Digest, Sha256};
        let now = 1798491600123;
        let hash = |n: usize| Sha256::digest(n.to_string());
        let id = |prefix: &str, n| format!("{prefix}_{}", &format!("{:x}", hash(n))[..32]);
        let session = Session { token: format!("kas_{}", encode(&hash(1))), session_id: id("ses", 2), recovered: false };
        let scope = format!("set_{}", encode(&hash(3)[..16]));
        let cost = |mut mail: kuvo_wire::mail::Envelope| {
            mail.0.insert("at".into(), json!(now));
            mail.0.insert("n".into(), json!(1798491600123456_i64));
            mail.packed_frame_size().unwrap() + 17
        };
        let baseline = cost(transfer_mail(&scope, Some(&session), None, None)) + cost(transfer_receipt(&scope, Some(&session), None));
        let receipt = cost(transfer_receipt(&scope, Some(&session), Some(43)));
        let resolve = cost(super::resolution(&scope, 43)) + cost(super::settlement(&scope, 43, false));
        println!("Unanswered delivery resolution: {resolve} bytes");
        assert!(resolve < 500);
        let owner = encode(&hash(77));
        for count in [0, 1, 10] {
            let mut ledger = Enrolled::default();
            let hold = id("hld", 4);
            ledger.started(&hold, count.max(1), now);
            for n in 0..count as usize {
                let sandbox = id("sbx", n + 5);
                let key = encode(&hash(n + 16));
                ledger.names.insert(sandbox.clone(), format!("Sandbox {}", n + 1));
                assert!(ledger.reserve(&hold, &sandbox, &key, now, Some(42)));
            }
            let saved = serde_json::to_vec(&ledger).unwrap();
            let before = saved.len();
            let mut history: Enrolled = serde_json::from_slice(&saved).unwrap();
            ledger.sending_to(&owner, 43, now, |_| false);
            let pending = serde_json::to_vec(&ledger).unwrap().len();
            let copy: Enrolled = serde_json::from_value(json!(ledger)).unwrap();
            let alone = cost(transfer_mail(&scope, None, copy.for_holder(&owner), None))
                + cost(transfer_receipt(&scope, None, Some(43)));
            println!("{count} invited, {alone} bytes without sign-in");
            assert!(alone < 650 + 110 * count as usize);
            let expected = cost(transfer_mail(&scope, Some(&session), ledger.for_holder(&owner), Some(123)));
            for n in 100..4100 {
                history.holds.push(id("hld", n));
                history.invited.push(encode(&hash(n)));
                history.erased.insert(id("sbx", n), Some(encode(&hash(n))));
            }
            history.sending_to(&owner, 43, now, |_| false);
            let bytes = cost(transfer_mail(&scope, Some(&session), history.for_holder(&owner), Some(123)));
            assert_eq!(expected, bytes);
            println!("{} invited, {baseline} bytes before, {} with rentals, {before} on disk, {pending} pending", count, bytes + receipt);
            assert!(bytes + receipt < 750 + 110 * count as usize);
        }
        let mut busy = Enrolled::default();
        for n in 0..1000 {
            assert!(busy.started(&id("hld", n), 1, now + n as u64 * 60_000));
        }
        let later = now + 1000 * 60_000;
        busy.sending_to(&owner, 43, later, |_| false);
        let mail = transfer_mail(&scope, Some(&session), busy.for_holder(&owner), Some(123));
        let mut next = Enrolled::default();
        assert!(next.decide(&owner, 43, super::Handover::read(&mail.0["accountTransfer"]["rentals"]), |_| true));
        assert_eq!(next.holds.len(), 1000);
        let many = cost(mail) + receipt;
        println!("1000 open checkouts: {many} bytes");
        assert!(many < 40_000);
    }

    #[test]
    fn plan_hints_compare_content_even_if_the_clock_or_main_moves_backwards() {
        let rows = rentals_from(&json!({"subscriptions":[{"id":"sub","kind":"sandbox","status":"active","periodEnd":null,
            "sandbox":{"id":"sbx_a","plan":"starter","billing":"monthly","state":"ready","pendingPlan":null,"pendingBilling":null,"overCapacity":false}}]})).unwrap();
        let mut known = super::KnownAccount { signed_in: Some(true), rows: Some(vec![rows[0].clone(); 4000]), ..Default::default() };
        let first = known.digest("first").unwrap();
        assert_eq!(first.len(), 16);
        known.owner = Some("another".into());
        known.epoch = Some(1);
        assert_eq!(known.digest("first").unwrap(), first);
        assert_ne!(known.digest("second").unwrap(), first);
        known.rows.as_mut().unwrap()[1999].sleeping = Some(true);
        assert_ne!(known.digest("first").unwrap(), first);
        known.signed_in = Some(false);
        assert_ne!(known.digest("first").unwrap(), first);
    }

    #[test]
    fn a_rental_whose_data_is_erased_is_followed_at_once() {
        let rows = |until: Option<&str>| rentals_from(&json!({"subscriptions":[{"id":"sub_1","kind":"sandbox","status":"canceled","periodEnd":null,
            "sandbox":{"id":"sb_1","plan":"starter","billing":"monthly","state":"ended","pendingPlan":null,"pendingBilling":null,"overCapacity":false,"computerKey":"key","exportUntil":until}}]})).expect("rows");
        let now = "2026-12-20T09:00:00Z".parse().unwrap();
        assert!(!awaiting_removal(&rows(Some("2026-12-21T09:00:00Z"))[0], now));
        assert!(awaiting_removal(&rows(Some("2026-12-19T09:00:00Z"))[0], now));
        assert!(awaiting_removal(&rows(None)[0], now));
    }

    #[test]
    fn payment_links_from_an_older_owner_only_open_at_creem() {
        for (path, key, status) in [("holds", "checkoutUrl", 201), ("licence/checkout", "checkoutUrl", 201), ("billing/portal", "url", 200)] {
            let call = Call { method: "POST".into(), path: format!("kuvo/account/{path}"), body: None };
            let send = |url: &str| forwarded(&call, Answer { status, value: json!({(key):url}) });
            for bad in ["http://creem.io/pay", "https://creem.io.example.org", "https://creem.io:444/", "https://user@creem.io", "file:///payment"] {
                assert_eq!(send(bad).status, 503, "{path} {bad}");
            }
            let url = if key == "url" { "https://creem.io/my-orders/login/abc" } else { "https://checkout.creem.io/ch_123" };
            assert_eq!(send(url).value[key], url);
        }
    }

    #[test]
    fn a_paid_grant_needs_no_checkout_address() {
        let call = Call { method: "POST".into(), path: "kuvo/account/holds".into(), body: None };
        let reply = forwarded(&call, Answer { status: 201, value: json!({
            "id":"grant", "plan":"pro", "billing":"monthly", "units":1, "expiresAt":"later",
            "state":"paid", "checkoutUrl":"https://example.org/thanks"
        }) });
        assert_eq!(reply.status, 201);
        assert_eq!(reply.value["state"], "paid");
        assert_eq!(reply.value["checkoutUrl"], "");
    }

    #[test]
    fn a_rented_computer_from_an_owner_on_a_newer_version_is_still_listed() {
        let call = Call { method: "GET".into(), path: "kuvo/account/subscriptions".into(), body: None };
        let sandbox = json!({"id":"sb_1","plan":"pro","billing":"monthly","state":"ready","pendingPlan":null,"pendingBilling":null,"overCapacity":false,"computerKey":null,"addedLater":"zone-1"});
        let newer = json!({"subscriptions":[{"id":"sub_1","kind":"sandbox","status":"active","billing":"monthly","periodEnd":null,"sandbox":sandbox,"addedLater":true}]});
        assert!(rental_from_subscription(&newer["subscriptions"][0]).is_none(), "the rental type is strict");
        let answer = forwarded(&call, Answer { status: 200, value: newer });
        let rental = rental_from_subscription(&answer.value["subscriptions"][0]).expect("listed");
        assert_eq!((rental.id.as_str(), rental.subscription_id.as_str()), ("sb_1", "sub_1"));

        // One that doesn't fit, and a refusal, are passed on as they came.
        for (status, value) in [(200, json!({"subscriptions":[{"id":1,"addedLater":true}]})), (503, json!({"reason":"account_unavailable","addedLater":1}))] {
            assert_eq!(forwarded(&call, Answer { status, value: value.clone() }).value, value);
        }
    }

    fn conform(method: &str, path: &str, mut value: serde_json::Value) -> Option<serde_json::Value> {
        kuvo_protocol::conform_answer(method, path, 200, &mut value, super::LENIENT).ok().map(|()| value)
    }

    fn plan(id: &str) -> serde_json::Value {
        json!({"id":id,"name":id,"units":1,"currency":"USD","monthlyCents":1900,"yearlyCents":19000,"available":true,"includesLicence":true})
    }

    fn subscription(id: &str, plan: &str, state: &str) -> serde_json::Value {
        let sandbox = json!({"id":format!("sb_{id}"),"plan":plan,"billing":"monthly","state":state,"pendingPlan":null,"pendingBilling":null,"overCapacity":false});
        json!({"id":id,"kind":"sandbox","status":"active","billing":"monthly","periodEnd":null,"sandbox":sandbox})
    }

    #[test]
    fn only_the_rental_that_sleeps_or_wakes_changes_on_disk() {
        use super::KnownAccount;
        use kuvo_store::files::file_stamp;
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("setup.rentals.json");
        let rental = |id, sleeping| {
            let mut sub = subscription(id, "pro", "ready");
            sub["sandbox"]["computerKey"] = json!(id);
            sub["sandbox"]["sleeping"] = json!(sleeping);
            rental_from_subscription(&sub).unwrap()
        };
        let plans = |sleeping| KnownAccount {
            signed_in: Some(true), rows: Some(vec![rental("one", true), rental("two", sleeping)]), ..Default::default()
        };
        let save = |next: KnownAccount| next.save(&file, KnownAccount::load(&file)).unwrap();
        save(plans(false));
        let first = KnownAccount::sleep_path(&file, &plans(false).rows.unwrap()[0]).unwrap();
        let stamps = || (file_stamp(&file).unwrap().unwrap(), file_stamp(&first).unwrap().unwrap());
        let before = stamps();
        save(plans(true));
        assert_eq!(KnownAccount::load(&file).rows, plans(true).rows);
        save(plans(false));
        assert_eq!(stamps(), before);
        let rows = KnownAccount::load(&file).rows.unwrap();
        assert_eq!(rows[0].sleeping, Some(true));
        assert_ne!(rows[1].sleeping, Some(true));
        save(KnownAccount::default());
        assert!(!first.exists());
    }

    /// A checkout's spot reaches the app; one from a service before reservations, or with a state
    /// added later, never stops its checkout from being read.
    #[test]
    fn a_checkouts_spot_reaches_the_app_and_never_stops_the_checkout() {
        let read = |spot: serde_json::Value| conform("GET", "kuvo/account/holds/hld_1", json!({"id":"hld_1","state":"pending","reservation":spot}));
        for spot in [json!({"state":"held","secondsLeft":252,"room":true}), json!({"state":"ended","room":false}), json!({"state":"none","room":true})] {
            assert_eq!(read(spot.clone()).expect("read")["reservation"], spot);
        }
        assert_eq!(read(json!({"state":"queued","room":true})).expect("read")["reservation"], json!({"state":"ended","room":true}));
        let before = json!({"id":"hld_1","state":"pending"});
        assert_eq!(conform("GET", "kuvo/account/holds/hld_1", before.clone()), Some(before));
        let mut started = json!({"id":"hld_1","plan":"pro","billing":"monthly","units":2,"expiresAt":"2026-12-03T12:05:00.000Z","checkoutUrl":"https://checkout.creem.io/ch_1","reservation":{"state":"held","secondsLeft":299,"room":true}});
        let sent = started.clone();
        assert!(kuvo_protocol::conform_answer("POST", "kuvo/account/holds", 201, &mut started, super::LENIENT).is_ok());
        assert_eq!(started, sent);
    }

    #[test]
    fn a_first_purchase_says_that_it_may_be_asked_about() {
        for paid in [json!({"id":"hld_1","state":"paid","askHeard":true}), json!({"id":"hld_1","state":"paid"})] {
            assert_eq!(conform("GET", "kuvo/account/holds/hld_1", paid.clone()), Some(paid));
        }
    }

    /// Tried again while the service can't be reached, then let go; what it took or refused isn't.
    #[tokio::test(start_paused = true)]
    async fn how_they_heard_is_sent_again_for_a_while_and_then_let_go() {
        let tries = |statuses: Vec<u16>| async move {
            let sent = std::cell::Cell::new(0);
            super::say_heard(|| {
                let status = statuses.get(sent.get()).copied().unwrap_or(503);
                sent.set(sent.get() + 1);
                async move { Answer { status, value: json!(null) } }
            }).await;
            sent.get()
        };
        assert_eq!(tries(vec![204]).await, 1);
        assert_eq!(tries(vec![503, 429, 204]).await, 3);
        assert_eq!(tries(vec![400]).await, 1);
        let began = tokio::time::Instant::now();
        assert_eq!(tries(Vec::new()).await, 5);
        assert_eq!(began.elapsed(), Duration::from_secs(30 + 120 + 600 + 1800));
    }

    #[test]
    fn a_plan_the_service_adds_later_is_left_out_and_the_others_show() {
        let licence = json!({"name":"Work licence","currency":"USD","monthlyCents":1200,"yearlyCents":12000});
        let offer = |plans: Vec<serde_json::Value>| json!({"sales":"open","plans":plans,"licence":licence});
        let shown = conform("GET", "kuvo/account/availability", offer(vec![plan("starter"), plan("ultra"), plan("pro"), plan("max")])).expect("shown");
        assert_eq!(shown, offer(vec![plan("starter"), plan("pro"), plan("max")]));
        let mut euro = plan("pro");
        euro["currency"] = json!("EUR");
        assert_eq!(conform("GET", "kuvo/account/availability", offer(vec![plan("starter"), euro])).expect("shown"), offer(vec![plan("starter")]));

        // A plan with a field missing or of another type is a broken answer, not a newer one:
        // the whole answer is refused, even beside a newer plan and whichever field comes first.
        let mut missing = plan("pro");
        missing.as_object_mut().unwrap().remove("units");
        let mut retyped = plan("pro");
        retyped["monthlyCents"] = json!("1900");
        let mut newer_and_broken = plan("ultra");
        newer_and_broken.as_object_mut().unwrap().remove("units");
        for broken in [missing, retyped, newer_and_broken] {
            assert_eq!(conform("GET", "kuvo/account/availability", offer(vec![plan("ultra"), plan("starter"), broken.clone()])), None, "{broken}");
        }
        // The answer itself keeps its shape: only plans are left out, never its other values.
        assert_eq!(conform("GET", "kuvo/account/availability", json!({"sales":"closing","plans":[plan("pro")],"licence":licence})), None);
    }

    /// Each plan's words for Plans (#5586), and whether the licence alone can be bought, come from
    /// the service and reach the app as they came; a service from before them still shows its
    /// plans, and words of another type are a broken answer.
    #[test]
    fn a_plans_words_reach_the_app_as_the_service_says_them() {
        let licence = json!({"name":"Work licence","currency":"USD","monthlyCents":1200,"yearlyCents":12000,"available":false,"onSale":true});
        let offer = |plans: Vec<serde_json::Value>| json!({"sales":"paused","plans":plans,"licence":licence});
        let mut pro = plan("pro");
        pro["pitch"] = json!("For running several agents at once.");
        pro["points"] = json!(["Everything in Small", "Work licence included"]);
        pro["note"] = json!("An optional note");
        pro["recommended"] = json!(true);
        let said = conform("GET", "kuvo/account/availability", offer(vec![plan("starter"), pro.clone()])).expect("shown");
        assert_eq!(said, offer(vec![plan("starter"), pro.clone()]));
        for (field, wrong) in [("pitch", json!(1)), ("points", json!("Everything in Small")), ("note", json!(["Personal"])), ("recommended", json!("yes"))] {
            let mut broken = pro.clone();
            broken[field] = wrong;
            assert_eq!(conform("GET", "kuvo/account/availability", offer(vec![plan("starter"), broken])), None, "{field}");
        }
    }

    #[test]
    fn a_sandbox_in_a_state_the_service_adds_later_shows_as_getting_ready() {
        let mut scheduled = subscription("sub_2", "pro", "ready");
        scheduled["sandbox"]["pendingPlan"] = json!("ultra");
        scheduled["sandbox"]["pendingBilling"] = json!("quarterly");
        let listed = json!({"subscriptions":[subscription("sub_1", "pro", "migrating"), scheduled, subscription("sub_3", "max", "ready")]});
        let shown = conform("GET", "kuvo/account/subscriptions", listed.clone()).expect("the list refreshes");
        // A pending change it can't name shows as none.
        let expected = json!({"subscriptions":[subscription("sub_1", "pro", "starting"), subscription("sub_2", "pro", "ready"), subscription("sub_3", "max", "ready")]});
        assert_eq!(shown, expected);
        let rental = rental_from_subscription(&shown["subscriptions"][0]).expect("listed");
        assert_eq!(serde_json::to_value(&rental.state).unwrap(), json!("starting"));

        // From a main computer on a newer version that knows the state, the same.
        let call = Call { method: "GET".into(), path: "kuvo/account/subscriptions".into(), body: None };
        assert_eq!(forwarded(&call, Answer { status: 200, value: listed }).value, shown);

        // A plan change or a cancellation answers one subscription: the same, there.
        let mut changed = subscription("sub_1", "pro", "migrating");
        changed["sandbox"]["pendingPlan"] = json!("ultra");
        changed["sandbox"]["pendingBilling"] = json!("quarterly");
        for action in ["change", "cancel"] {
            let path = format!("kuvo/account/subscriptions/sub_1/{action}");
            assert_eq!(conform("POST", &path, changed.clone()), Some(subscription("sub_1", "pro", "starting")), "{action}");
        }

        // A subscription is never left out, or the main computer would forget a rented computer
        // still paid for: one on a plan the box doesn't know refuses the list, which keeps the
        // rented computers it knows.
        let newer = json!({"subscriptions":[subscription("sub_1", "ultra", "ready"), subscription("sub_3", "max", "ready")]});
        assert_eq!(conform("GET", "kuvo/account/subscriptions", newer.clone()), None);
        // Passed on so by a main computer on a newer version, it keeps them too.
        assert_eq!(rentals_from(&forwarded(&call, Answer { status: 200, value: newer }).value), None);
        let licence = json!({"id":"sub_4","kind":"licence","status":"active","billing":"monthly","periodEnd":null,"sandbox":null});
        let read = rentals_from(&json!({"subscriptions":[subscription("sub_3", "max", "ready"), licence]})).expect("read");
        assert_eq!(read.iter().map(|rental| rental.id.as_str()).collect::<Vec<_>>(), ["sb_sub_3"]);
        // One checkout bought several: every sandbox the subscription bills is a rented computer.
        let mut several = subscription("sub_5", "pro", "ready");
        let second = json!({"id":"sb_sub_5b","plan":"pro","billing":"monthly","state":"zone-9","pendingPlan":null,"pendingBilling":null,"overCapacity":false});
        several["sandbox"]["sleeping"] = json!(true);
        several["sandboxes"] = json!([several["sandbox"].clone(), second]);
        let shown = conform("GET", "kuvo/account/subscriptions", json!({"subscriptions":[several]})).expect("shown");
        let read = rentals_from(&shown).expect("read");
        assert_eq!(read.iter().map(|rental| rental.id.as_str()).collect::<Vec<_>>(), ["sb_sub_5", "sb_sub_5b"]);
        assert_eq!(read[0].sleeping, Some(true));
        assert_eq!(read[1].sleeping, None);
        let second = serde_json::to_value(&read[1]).expect("a rental");
        assert_eq!((second["subscriptionId"].as_str(), second["state"].as_str()), (Some("sub_5"), Some("starting")), "billed by the one subscription; a state it doesn't know is getting ready");
        // One of them cancelled by itself: its own end, not the others' renewal, and once ended the
        // way back a cancelled one has.
        let mut one_ends = shown["subscriptions"][0].clone();
        one_ends["sandboxes"][1]["endsAt"] = json!("2027-01-14T12:00:00Z");
        one_ends["sandboxes"][0]["endsAt"] = json!(null);
        one_ends["changes"] = json!({"starter":"room","pro":"room","max":"in a while"});
        for path in ["kuvo/account/subscriptions/sub_5/cancel", "kuvo/account/subscriptions/sub_5/sandboxes/sb_sub_5b/cancel", "kuvo/account/subscriptions/sub_5/change"] {
            let answered = conform("POST", path, one_ends.clone()).expect("shown");
            assert_eq!((&answered["changes"]["pro"], &answered["changes"]["max"]), (&json!("room"), &json!("sold_out")), "a word it doesn't know offers nothing");
            let read = super::rentals_of_subscription(&answered).expect("read");
            let of = |rental: &super::Rental| { let said = serde_json::to_value(rental).unwrap(); (said["status"].clone(), said["renews"].clone()) };
            assert_eq!(of(&read[0]), (json!("active"), json!(null)));
            assert_eq!(of(&read[1]), (json!("scheduled_cancel"), json!("2027-01-14T12:00:00Z")));
        }
        one_ends["sandboxes"][1]["state"] = json!("ended");
        let read = super::rentals_of_subscription(&one_ends).expect("read");
        assert_eq!(serde_json::to_value(&read[1]).unwrap()["status"], json!("canceled"));
        // Elsewhere values stay a closed set: a checkout in a state the box doesn't know is refused.
        assert_eq!(conform("GET", "kuvo/account/holds/checkout-1", json!({"id":"checkout-1","state":"refunded"})), None);
        // And a missing field or a state of another type is a broken answer.
        assert_eq!(conform("GET", "kuvo/account/subscriptions", json!({"subscriptions":[subscription("sub_1", "pro", "ready"), {"id":"sub_2"}]})), None);
        let mut retyped = subscription("sub_1", "pro", "ready");
        retyped["sandbox"]["state"] = json!(3);
        assert_eq!(conform("GET", "kuvo/account/subscriptions", json!({"subscriptions":[retyped]})), None);
    }

    /// Your other computers read these rows strictly, released ones too: what they don't know isn't
    /// sent, so a row is the same bytes as before.
    #[test]
    fn rows_for_other_computers_have_only_what_released_ones_know() {
        let mut ended = subscription("sub_1", "pro", "ended");
        let before = rentals_from(&json!({ "subscriptions": [ended.clone()] }));
        ended["sandbox"]["resumesOnGrant"] = json!(true);
        let now = rentals_from(&json!({ "subscriptions": [ended] }));
        assert_eq!(now.as_ref().unwrap()[0].resumes_on_grant, Some(true), "known here");
        let sent = |rows| serde_json::to_string(&super::rows_for_peers(&rows)).unwrap();
        assert_eq!(sent(now), serde_json::to_string(&before).unwrap());
    }

    /// A checkout the service refuses says why: an open checkout and the hourly limit each have
    /// their own words, not the generic ones; other refusals keep theirs and their known fields.
    #[test]
    fn a_refused_checkout_says_which_limit_stopped_it() {
        let generic = "Kuvo Account couldn’t complete that request. Try again.";
        // As the service sends them (account/src/errors.ts): `{error}` with its status.
        let open = super::refusal("holds", 409, &json!({"error":"hold_open"}));
        assert_eq!((open.status, &open.value["reason"]), (409, &json!("hold_open")));
        assert_eq!(open.value["message"], "You already have a checkout open. Finish it in your browser, or try again in an hour.");
        let hourly = super::refusal("holds", 429, &json!({"error":"too_many_holds"}));
        assert_eq!((hourly.status, &hourly.value["reason"]), (429, &json!("too_many_holds")));
        assert_eq!(hourly.value["message"], "You’ve started too many checkouts in a short time. Try again later.");

        let sold_out = super::refusal("holds", 409, &json!({"error":"sold_out"}));
        assert_eq!(sold_out.value, json!({"reason":"sold_out","message":"That plan is sold out. You can join the waitlist."}));
        let licence = super::refusal("licence/checkout", 409, &json!({"error":"sales_paused"}));
        assert_eq!(licence.value["message"], "The work licence isn’t on sale right now.");
        for (reason, words) in [("sold_out", "There isn’t room for a bigger plan right now."), ("sales_paused", "Bigger plans aren’t on sale right now.")] {
            let kept = super::refusal("subscriptions/sub_1/change", 409, &json!({"error":reason}));
            assert_eq!(kept.value["message"], format!("{words} The plan stays as it is, and you weren’t charged."));
        }
        let several = super::refusal("subscriptions/sub_1/cancel", 409, &json!({"error":"several_sandboxes"}));
        assert_eq!(several.value["message"], "Several sandboxes are billed together. Update Kuvo to cancel one of them.");
        let together = super::refusal("subscriptions/sub_1/change", 409, &json!({"error":"several_sandboxes"}));
        assert!(together.value["message"].as_str().is_some_and(|said| said.contains("their plan changes together") && said.contains("you weren’t charged")));
        let several = Call { method: "POST".into(), path: "kuvo/account/subscriptions/sub_1/change".into(), body: Some(json!({"plan":"pro","billing":"monthly","sandboxes":["sbx_1","sbx_2"]})) };
        assert!(super::Account::valid(&several));
        assert!(forwarded(&several, Answer::error(400, "invalid_request", "That isn't an account request.")).value["message"].as_str().is_some_and(|said| said.starts_with("Update Kuvo on your main computer")));
        let unknown = super::refusal("subscriptions/sub_1/sandboxes/sbx_1/cancel", 404, &json!({"error":"not_found"}));
        assert_eq!(unknown.value["message"], "This sandbox can’t be cancelled by itself right now, and nothing was cancelled. Try again later.");
        let older = |path: &str| forwarded(&Call { method: "POST".into(), path: path.into(), body: None }, Answer::error(400, "invalid_request", "That isn't an account request."));
        assert_eq!(older("kuvo/account/subscriptions/sub_1/sandboxes/sbx_1/cancel").value["message"], "Update Kuvo on your main computer to cancel one of several sandboxes. Nothing was cancelled.");
        assert_eq!(older("kuvo/account/subscriptions/sub_1/cancel").value["message"], "That isn't an account request.");
        let limited = super::refusal("holds", 429, &json!({"error":"rate_limited","retryAfterSeconds":30,"secret":"x"}));
        assert_eq!(limited.value, json!({"reason":"rate_limited","message":generic,"retryAfterSeconds":30}));
        let wrong = super::refusal("holds", 400, &json!({"error":"wrong_code","attemptsLeft":2}));
        assert_eq!(wrong.value, json!({"reason":"wrong_code","message":"That code doesn't match. Try again.","attemptsLeft":2}));
        let unsaid = super::refusal("holds", 502, &json!({}));
        assert_eq!(unsaid.value, json!({"reason":"account_unavailable","message":generic}));
    }

    #[test]
    fn every_lenient_place_names_a_route_the_box_answers() {
        for rule in super::LENIENT {
            let (method, path) = rule.route.split_once(' ').expect("METHOD path");
            let route = kuvo_protocol::route(method, path).unwrap_or_else(|| panic!("{}", rule.route));
            assert_eq!((route.method, route.path), (method, path));
            assert!(route.answer(200).or(route.answer(201)).is_some(), "{}", rule.route);
        }
    }

    #[test]
    fn a_signed_out_setup_reads_its_rented_computers_seldom() {
        assert_eq!(refresh_after(Some(false)), Duration::from_secs(300));
        assert_eq!(refresh_after(Some(true)), Duration::from_secs(1));
        assert_eq!(refresh_after(None), Duration::from_secs(1));
    }

    fn scratch() -> std::io::Result<bool> {
        Ok(true)
    }

    fn real_home() -> std::io::Result<bool> {
        Ok(false)
    }

    #[test]
    fn a_release_box_reaches_the_live_service_whatever_is_set() {
        for test_url in [None, Some("http://127.0.0.1:9/".to_owned())] {
            let url = endpoint(true, test_url, real_home).unwrap().unwrap();
            assert_eq!(url.as_str(), "https://api.kuvo.run/");
            assert_eq!(url.join("/v1/availability").unwrap().as_str(), "https://api.kuvo.run/v1/availability");
        }
    }

    #[test]
    fn a_debug_box_reaches_only_a_loopback_service_from_a_scratch_home() {
        assert_eq!(endpoint(false, None, scratch).unwrap(), None);
        assert_eq!(endpoint(false, Some("http://127.0.0.1:4100".into()), real_home).unwrap(), None);
        for refused in ["https://api.kuvo.run", "http://localhost:4100", "http://10.0.0.2:4100", "https://127.0.0.1:4100", "not a url"] {
            assert_eq!(endpoint(false, Some(refused.into()), scratch).unwrap(), None, "{refused}");
        }
        let url = endpoint(false, Some("http://127.0.0.1:4100".into()), scratch).unwrap().unwrap();
        assert_eq!(url.as_str(), "http://127.0.0.1:4100/");
    }
}
