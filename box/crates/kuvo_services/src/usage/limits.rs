//! Resident-local accepted plan limits and their client projections.
use super::{
    caps::Caps,
    limits_peers::{AWAY, AccountMail, Book, Reading},
    readings::{Milestone, Trail, Window, equivalent_trail, same_reset},
    settings,
};
use kuvo_os::timer_fires::{self, Timer};
#[path = "limits_confirm.rs"]
mod confirm;
#[path = "limits_counts.rs"]
mod counts;
pub use counts::{Sign, Signs};
#[path = "limits_observe.rs"]
mod observe;
#[path = "limits_project.rs"]
mod project;
#[path = "limits_sharing.rs"]
mod sharing;
#[path = "limits_view.rs"]
mod view;
use project::*;
#[path = "limits_routes.rs"]
mod routes;
pub use routes::register;
pub use routes::register_refresh;
#[cfg(test)]
#[path = "limits_tests.rs"]
mod tests;
use crate::limits_menu::MenuLimits;
use http::StatusCode;
use kuvo_protocol::{
    JsonStatus, Route, RouteSpec,
    shape::{Primitive, Shape},
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// Antigravity readings are enabled in production. An isolated scenario
/// opts in only when it has a stand-in endpoint.
fn antigravity_plan_limits() -> bool {
    let test = |name| std::env::var(name).as_deref() == Ok("1");
    if cfg!(test) || test("KUVO_TEST_PATH_ONLY") {
        test("KUVO_TEST_ANTIGRAVITY_LIMITS")
    } else {
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
    Antigravity,
    Cursor,
    Grok,
    Copilot,
    Openrouter,
    Zai,
    Ollama,
    Opencode,
    /// A name from a newer computer; no local reader or reset is inferred.
    Future(String),
}
impl Serialize for Provider {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}
impl<'de> Deserialize<'de> for Provider {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        if name.is_empty()
            || name.len() > 40
            || !name.as_bytes()[0].is_ascii_lowercase() && !name.as_bytes()[0].is_ascii_digit()
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(serde::de::Error::custom("Invalid usage service name"));
        }
        Ok(match name.as_str() {
            "claude" => Self::Claude,
            "codex" => Self::Codex,
            "antigravity" => Self::Antigravity,
            "cursor" => Self::Cursor,
            "grok" => Self::Grok,
            "copilot" => Self::Copilot,
            "openrouter" => Self::Openrouter,
            "zai" => Self::Zai,
            "ollama" => Self::Ollama,
            "opencode" => Self::Opencode,
            _ => Self::Future(name),
        })
    }
}
impl Provider {
    pub fn name(&self) -> &str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
            Self::Grok => "grok",
            Self::Copilot => "copilot",
            Self::Openrouter => "openrouter",
            Self::Zai => "zai",
            Self::Ollama => "ollama",
            Self::Opencode => "opencode",
            Self::Future(name) => name,
        }
    }
    fn title(&self, agent: bool) -> &str {
        match self {
            Self::Claude => "Claude",
            Self::Codex if agent => "Codex",
            Self::Codex => "ChatGPT",
            Self::Antigravity => "Antigravity",
            Self::Cursor => "Grok Build",
            Self::Grok if agent => "Grok",
            Self::Grok => "SuperGrok",
            Self::Copilot => "Copilot",
            Self::Openrouter => "OpenRouter",
            Self::Zai => "Z.ai",
            Self::Ollama => "Ollama",
            Self::Opencode => "OpenCode Go",
            Self::Future(name) => name,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub provider: String,
    pub service: Provider,
    pub account: Option<String>,
    pub label: Option<String>,
    // A display-only login from the current local sign-in. Not stored or sent to peers.
    #[serde(skip)]
    pub login: Option<String>,
    // Identity is a domain-separated hash of the maker's account id, not the credential.
    pub identity: Option<String>,
    pub sign_in: String,
    // The local Claude settings card key; never included in peer account mail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_card: Option<String>,
}
impl Account {
    pub fn row(&self, key: &str) -> String {
        self.identity.as_ref().map_or_else(
            || format!("{key}/{}", self.provider),
            |id| format!("{}#{id}", self.service.name()),
        )
    }
    pub fn title(&self) -> String {
        let base = self.service.title(self.account.is_some());
        self.label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map_or_else(|| base.into(), |s| format!("{base} · {}", s.trim()))
    }
    pub fn notice_card_of(raw: &str) -> Option<String> {
        let suffix = raw.strip_prefix("anthropic:")?;
        Some(format!(
            "claude@{}",
            hex::encode(&Sha256::digest(suffix.to_lowercase().as_bytes())[..4])
        ))
    }
    pub fn identity_of(raw: &str) -> String {
        hex::encode(&Sha256::digest(format!("kuvo-code plan limits account v1\n{raw}"))[..8])
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fact {
    /// Usage and Accounts destinations for this delivery. Derived from the current sign-in, never
    /// persisted or taken from a peer's notice.
    #[serde(skip)]
    pub open: String,
    pub id: String,
    pub row: String,
    pub service: Provider,
    pub account_name: String,
    pub window_name: String,
    pub window: String,
    pub milestone: Milestone,
    pub at: u64,
    pub remaining: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarder: Option<String>,
}
impl Fact {
    fn new(
        account: &Account,
        key: &str,
        window: &Window,
        milestone: Milestone,
        count: u32,
    ) -> Self {
        let row = account.row(key);
        let hash = Sha256::digest(
            serde_json::to_vec(&(
                &row,
                window.limit_key(),
                window
                    .resets_at
                    .map(|at| at.saturating_add(500) / 1000)
                    .unwrap_or(0),
                milestone,
                count,
            ))
            .expect("serializable notice"),
        );
        Self {
            open: String::new(),
            id: format!("usage_{}", hex::encode(hash)),
            row,
            service: account.service.clone(),
            account_name: account.title(),
            window_name: window.title(),
            window: window.id.clone(),
            milestone,
            at: window.read,
            remaining: 1.0 - window.used,
            resets_at: window.resets_at,
            forwarder: None,
        }
    }
    fn current(&self, now: u64) -> bool {
        self.at <= now && now - self.at < 600_000 && self.resets_at.is_none_or(|a| a > now)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    account: Account,
    #[serde(default)]
    facts: super::plan_facts::Facts,
    trails: BTreeMap<String, Trail>,
    #[serde(default)]
    partial_missing: BTreeSet<String>,
    #[serde(default)]
    window_order: Vec<String>,
    #[serde(default)]
    notices: Vec<Fact>,
    #[serde(default, skip_serializing_if = "is_zero")]
    refusals: u8,
    /// This locally admitted sign-in deferred a read to a peer’s real observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    borrowed_until: Option<u64>,
}
impl Entry {
    fn plan_at(&self) -> Option<u64> {
        self.facts.plan_read.or_else(|| self.facts.problem.is_none().then_some(self.facts.checked).flatten())
    }

    fn plan_deadline(&self) -> Option<u64> {
        let every = if self.account.service == Provider::Claude { 15 * 60_000 } else { super::readings::FRESH_WINDOW_MS };
        Some(self.plan_at()?.saturating_add(every).saturating_add(1))
    }

    fn current_plan(&self, now: u64) -> Option<&str> {
        let facts = &self.facts;
        let at = self.plan_at()?;
        let valid = match &facts.problem {
            None => facts.checked == Some(at),
            Some(problem) => problem.reason == Some(super::plan_facts::ProblemReason::NoSource),
        };
        (valid && now < self.plan_deadline()?)
            .then_some(facts.plan.as_deref()).flatten()
    }

    fn display_name_with_plan(&self, plan: Option<&str>) -> String {
        let account = &self.account;
        if let Some(slot) = account.account.as_deref() {
            return kuvo_agents::accounts::display_account(
                kuvo_agents::accounts::Provider::parse(&account.provider)
                    .map(|p| p.kind.display_name()).unwrap_or(account.service.title(true)),
                plan, account.login.as_deref(), account.label.as_deref(), slot);
        }
        account.title()
    }

    fn display_name(&self, now: u64) -> String {
        self.display_name_with_plan(self.current_plan(now))
    }

    /// The reset a reading proves for this stop. An already accepted, complete reading
    /// newer than the failure can prove room; a reading near the failure can name a reset
    /// the error omitted. An unrelated model's meter alone proves neither.
    fn reset_after(&self, model: &str, stopped_at: u64, now: u64, model_scoped: bool) -> Option<u64> {
        // (A check that failed after a reading doesn't undo the reset it read; only a plan with
        // no allowance, or one that ended, has none.)
        if self.no_allowance()
            || self.facts.problem.as_ref().is_some_and(|p| p.kind == super::plan_facts::ProblemKind::Ended)
        {
            return None;
        }
        let model = model.to_ascii_lowercase();
        let matches = |name: &str| !name.is_empty() && model.contains(&name.to_ascii_lowercase());
        // (A window the agent says counts a group of models, Antigravity's, names them by ID.)
        let pool = |window: &Window| self.facts.pool_models.get(&window.id).filter(|ids| !ids.is_empty());
        let named = |window: &Window| window.model.is_some() || pool(window).is_some();
        let counts = |window: &Window| {
            window.model.as_deref().is_some_and(matches)
                || pool(window).is_some_and(|ids| ids.iter().any(|id| id.eq_ignore_ascii_case(&model)))
        };
        let model_known = self.trails.values().any(|trail| counts(&trail.current));
        // For a default alias, the actual model can be any of the named windows.
        let windows: Vec<_> = self.trails.values().map(|trail| &trail.current)
            .filter(|window| !model_known || !named(window) || counts(window))
            .collect();
        if windows.is_empty()
            || model_scoped && ((!model_known && model != "default")
                || !windows.iter().any(|window| named(window)))
        {
            return None;
        }
        if self.facts.problem.is_none()
            && !self.facts.partial && self.partial_missing.is_empty()
            && self.facts.checked.is_some_and(|checked| checked > stopped_at)
            && windows.iter().all(|window| {
                window.read > stopped_at && window.fresh(now) && window.used < 0.99
            })
        {
            return Some(now);
        }
        let exhausted: Vec<_> = windows.into_iter().filter(|window| {
            // Idle accounts are read less often than every five minutes. A fresh,
            // full window still covering the failure can name its reset too.
            let current = window.fresh(now) && window.resets_at.is_some() && self.counts(window, &model);
            window.used >= 0.995 && (window.read.abs_diff(stopped_at) <= 5 * 60_000 || current)
                && window.resets_at.is_none_or(|reset| reset >= stopped_at && reset >= window.read)
        }).collect();
        if exhausted.is_empty()
            || model_scoped && !exhausted.iter().any(|window| named(window))
            || exhausted.iter().any(|window| window.resets_at.is_none())
        {
            return None;
        }
        exhausted.iter().filter_map(|window| window.resets_at).max()
    }

    /// Whether `w` counts what `model` uses: the plan's own windows always, a model's (or a
    /// pool's) only where it's one of them.
    fn counts(&self, w: &Window, model: &str) -> bool {
        let pool = self.facts.pool_models.get(&w.id).filter(|ids| !ids.is_empty());
        if ["default", "auto"].iter().any(|any| model.eq_ignore_ascii_case(any)) || w.model.is_none() && pool.is_none() {
            return true;
        }
        w.model.as_deref().is_some_and(|name| model.to_ascii_lowercase().contains(&name.to_ascii_lowercase()))
            || pool.is_some_and(|ids| ids.iter().any(|id| id.eq_ignore_ascii_case(model)))
    }
    /// Whether its readings hold turns at caps: not one without an allowance, or that ended.
    fn holds_at_caps(&self) -> bool {
        !self.no_allowance() && self.facts.problem.as_ref().is_none_or(|p| p.kind != super::plan_facts::ProblemKind::Ended)
    }
    /// The account with its plan, as a cap's words name it.
    fn cap_title(&self) -> String {
        let title = self.account.title();
        match self.facts.plan.as_deref().map(str::trim).filter(|p| !p.is_empty() && !title.contains(*p)) {
            Some(plan) => format!("{title} · {plan}"),
            None => title,
        }
    }
    fn no_allowance(&self) -> bool {
        self.facts.no_allowance == Some(true)
            || match self.account.service {
                Provider::Cursor => super::plan_facts::free_plan(self.facts.plan.as_deref()),
                // COMPAT(2027-03-11): Older readers invented a zero weekly percentage from absent billing data.
                // An unlabeled zero reading does not establish an allowance.
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                Provider::Grok => {
                    super::plan_facts::free_plan(self.facts.plan.as_deref())
                        || self.facts.no_allowance.is_none()
                            && self.facts.plan.is_none()
                            && (!self.trails.is_empty()
                                || self.facts.checked.is_some() && self.facts.problem.is_none())
                            && self.trails.values().all(|trail| trail.current.used == 0.)
                            && self.facts.balance.is_none()
                            && self.facts.extras.is_empty()
                }
                _ => false,
            }
    }
}
fn is_zero(value: &u8) -> bool {
    *value == 0
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    version: u32,
    entries: BTreeMap<String, Entry>,
    #[serde(default)]
    order: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notice_setup: Option<String>,
    /// The first confirmed Codex identity for each folder. None means more
    /// than one account has used it: native log events have no account proof.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    codex_log_accounts: BTreeMap<String, Option<String>>,
    /// How much each account was used when last counted, which orders the rail. Kept, so its
    /// circles start in their places instead of changing them once Insights has been read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    rail_use: BTreeMap<String, TurnUse>,
}
impl Saved {
    fn ordered(&self) -> Vec<&Entry> {
        let mut seen = std::collections::BTreeSet::new();
        self.order
            .iter()
            .chain(self.entries.keys())
            .filter(|provider| seen.insert(*provider))
            .filter_map(|provider| self.entries.get(provider))
            .collect()
    }
}
fn mark_projection_due(projected_through: &mut u64, deadline: u64, observed: u64) -> bool {
    if observed < deadline {
        return false;
    }
    *projected_through = observed;
    true
}

fn peer_borrow_until(checked: u64, now: u64, every: u64, agreed: Option<u64>) -> Option<u64> {
    let next = checked.saturating_add(every).saturating_add(2 * 60_000);
    // Honor the slack only if a fresh reading already deferred this computer.
    (now.saturating_sub(checked) < every || agreed.is_some_and(|at| at > now && next > now))
        .then_some(next)
}

/// A setup change invalidates notice decisions, not the accepted usage numbers.
fn update_notice_scope(
    state: &mut Saved,
    previous: Option<&str>,
    scope: Option<&str>,
) -> (bool, bool) {
    let replaced = scope.is_some_and(|scope| {
        state
            .notice_setup
            .as_deref()
            .or(previous)
            .is_some_and(|old| old != scope)
    });
    if replaced {
        for entry in state.entries.values_mut() {
            entry.notices.clear();
            for trail in entry.trails.values_mut() {
                trail.clear_fired();
            }
        }
    }
    let changed = scope.is_some_and(|scope| state.notice_setup.as_deref() != Some(scope));
    if changed {
        state.notice_setup = scope.map(str::to_owned);
    }
    (changed, replaced)
}

/// Resolve the pins on the same notice occurrence, not on every new directory
/// view. A known pin survives a holder leaving; only a conflicting pin can
/// change it. An unpinned decision waits until membership is known.
fn reconcile_notice_pins(
    state: &mut Saved,
    book: &mut Book,
    local_key: &str,
    now: u64,
) -> (bool, bool) {
    if book.scope.is_none() {
        return (false, false);
    }
    let mut facts = BTreeMap::<String, (String, Option<String>)>::new();
    let local_facts = state.entries.values().flat_map(|e| &e.notices);
    let peer_facts = book
        .peers
        .iter()
        .filter(|(key, peer)| book.roster.contains_key(*key) && peer.setup == book.scope)
        .flat_map(|(_, peer)| peer.accounts.iter().flat_map(|a| &a.notices));
    for fact in local_facts.chain(peer_facts).filter(|f| f.current(now)) {
        let (_, pin) = facts
            .entry(fact.id.clone())
            .or_insert_with(|| (fact.row.clone(), None));
        if let Some(given) = &fact.forwarder
            && pin.as_ref().is_none_or(|old| given < old)
        {
            *pin = Some(given.clone());
        }
    }
    for (row, pin) in facts.values_mut() {
        if pin.is_some() {
            continue;
        }
        let local = state
            .entries
            .values()
            .any(|entry| entry.account.row(local_key) == row.as_str())
            .then_some(local_key);
        let peer = book
            .peers
            .iter()
            .filter(|(key, peer)| {
                book.roster.contains_key(*key)
                    && peer.setup == book.scope
                    && now.saturating_sub(peer.heard) <= AWAY
            })
            .filter(|(key, peer)| {
                peer.accounts
                    .iter()
                    .any(|account| account.row(key) == row.as_str())
            })
            .map(|(key, _)| key.as_str())
            .min();
        *pin = local.into_iter().chain(peer).min().map(str::to_owned);
    }
    let update = |fact: &mut Fact| {
        let Some((_, pin)) = facts.get(&fact.id) else {
            return false;
        };
        if &fact.forwarder == pin {
            return false;
        }
        fact.forwarder = pin.clone();
        true
    };
    let mut local_changed = false;
    for fact in state.entries.values_mut().flat_map(|e| &mut e.notices) {
        local_changed |= update(fact);
    }
    let mut peer_changed = false;
    for (key, peer) in &mut book.peers {
        if !book.roster.contains_key(key) || peer.setup != book.scope {
            continue;
        }
        for fact in peer
            .accounts
            .iter_mut()
            .flat_map(|account| &mut account.notices)
        {
            peer_changed |= update(fact);
        }
    }
    (local_changed, peer_changed)
}

fn same_account(a: &Account, b: &Account) -> bool {
    a.service == b.service
        && a.identity
            .as_ref()
            .is_some_and(|id| b.identity.as_ref() == Some(id))
}
fn same_sign_in(a: &Account, b: &Account) -> bool {
    if a.service == Provider::Codex && a.account.is_some() && a.sign_in != b.sign_in {
        return false;
    }
    if a.identity.is_some() && b.identity.is_some() {
        same_account(a, b)
    } else {
        a.provider == b.provider && a.sign_in == b.sign_in
    }
}
/// The same entitlement decision is used by Accounts and the scheduled reader.
fn engine_subscription_ended(
    account: &Account,
    local: Option<&super::plan_facts::Facts>,
    book: &Book,
) -> bool {
    if account.service != Provider::Opencode {
        return local.is_some_and(|facts| facts.subscription_ended());
    }
    let peer = book.peers.iter()
        // A peer's established subscription reading survives scope changes.
        .filter(|(key, _)| book.roster.contains_key(*key))
        .flat_map(|(_, peer)| &peer.accounts)
        .filter(|other| same_account(account, &other.account()))
        .map(|other| &other.facts);
    super::plan_facts::latest_go_entitlement(local.into_iter().chain(peer))
        .is_some_and(|entitlement| entitlement.ended)
}
/// Ordered by turns in the last fortnight, then by most recent use.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct TurnUse {
    pub turns: u64,
    pub last: i64,
}

type Tell = dyn Fn(Fact, kuvo_setup::usage_notices::Delivery) -> bool + Send + Sync;
#[derive(Clone)]
pub struct Service {
    home: PathBuf,
    file: Arc<kuvo_store::kept_file::KeptFile>,
    state: Arc<Mutex<Saved>>,
    cache_error: Option<Arc<str>>,
    legacy: Arc<Mutex<super::legacy_limits::Cache>>,
    settings: settings::Service,
    menu: MenuLimits,
    name: String,
    key: String,
    tell: Arc<std::sync::OnceLock<Arc<Tell>>>,
    told: Arc<Mutex<BTreeMap<String, u64>>>,
    refreshing: Arc<tokio::sync::Mutex<()>>,
    /// Odd while a client manual round runs, advanced when it ends. A manual
    /// press can join that round even if it completes before its reply wait.
    explicit_round: Arc<std::sync::atomic::AtomicU64>,
    /// Sign-ins known at the start of that round. A press after a switch
    /// must not join an earlier round that sampled another account.
    explicit_sign_ins: Arc<Mutex<BTreeMap<String, String>>>,
    passive_due: Arc<Mutex<BTreeMap<String, (String, u64)>>>,
    engine_successes: Arc<Mutex<BTreeMap<String, (String, u64)>>>,
    ended_list_checks: Arc<Mutex<BTreeMap<String, (String, u64)>>>,
    last_turn_save: Arc<std::sync::atomic::AtomicU64>,
    refresh_failed: Arc<std::sync::atomic::AtomicBool>,
    refresh_completed: Arc<std::sync::atomic::AtomicU64>,
    changes: tokio::sync::watch::Sender<u64>,
    reset_permission: Arc<Mutex<BTreeMap<String, bool>>>,
    peer_file: Arc<kuvo_store::kept_file::KeptFile>,
    peer_book: Arc<Mutex<Book>>,
    /// The sign-ins drawn as one row, each with all of them, the row's own first (`publish`).
    /// None until the rows are first put together.
    joined: Arc<Mutex<Option<BTreeMap<String, Vec<String>>>>>,
    remote_refresh: tokio::sync::broadcast::Sender<bool>,
    local_refresh: tokio::sync::broadcast::Sender<Vec<String>>,
    turn_refresh: tokio::sync::broadcast::Sender<String>,
    /// Replacements found before the refresh reader starts must survive startup.
    codex_changes: Arc<Mutex<BTreeSet<String>>>,
    peer_passive_refresh: tokio::sync::watch::Sender<u64>,
    counts: Arc<Mutex<counts::Asked>>,
    /// Sign-ins whose count of resets is to be read again.
    count_reads: tokio::sync::broadcast::Sender<String>,
    /// Isolated scenarios opt in to Antigravity readings.
    antigravity: bool,
}
/// This computer's accounts as Usage lists them: each one's title, and its plan where it's read.
#[derive(Default)]
pub struct AccountNames {
    sign_ins: BTreeMap<String, String>,
    names: BTreeMap<String, Option<(String, Option<String>)>>,
}

impl AccountNames {
    /// None where `provider` is signed in as another than `mark`.
    pub fn of(&self, provider: &str, mark: Option<&str>) -> Option<(String, Option<String>)> {
        if mark.is_some_and(|mark| self.sign_ins.get(provider).is_none_or(|sign_in| sign_in != mark)) {
            return None;
        }
        self.names.get(provider).cloned().flatten()
    }
}

impl Service {
    pub fn new(
        home: PathBuf,
        settings: settings::Service,
        menu: MenuLimits,
        name: String,
        key: String,
    ) -> Self {
        // COMPAT(2027-03-11): Keep the additional acceptance evidence separately from the legacy cache, which
        // lacks corroboration and current-window pace state. A bad cache must never stop
        // the resident or be overwritten with an empty reading.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let file = home.join("agents/usage/accepted-limits.json");
        let read = || -> Result<Saved, Box<dyn std::error::Error>> {
            let kept = match kuvo_store::files::read(&file)? {
                Some(bytes) => serde_json::from_slice::<Saved>(&bytes)?,
                None => Saved::default(),
            };
            if kept.version > 1 {
                return Err("Unsupported accepted plan limits format".into());
            }
            Ok(kept)
        };
        let (mut saved, cache_error) = match read() {
            Ok(saved) => (saved, None),
            Err(error) => {
                eprintln!("Could not read accepted plan limits: {error}");
                (Saved::default(), Some(Arc::<str>::from(error.to_string())))
            }
        };
        saved.version = 1;
        for entry in saved.entries.values_mut() {
            let count = entry.trails.len();
            entry.trails.retain(|_, trail| trail.valid_kept());
            if entry.trails.len() != count {
                entry
                    .window_order
                    .retain(|id| entry.trails.contains_key(id));
                entry
                    .partial_missing
                    .retain(|id| entry.trails.contains_key(id));
                entry
                    .notices
                    .retain(|notice| entry.trails.contains_key(&notice.window));
                entry.facts.checked = None;
                entry.facts.values_read = None;
                entry.facts.next = None;
                entry.borrowed_until = None;
            }
        }
        let legacy_cache = if file.exists() || cache_error.is_some() {
            super::legacy_limits::Cache::default()
        } else {
            super::legacy_limits::Cache::load(&home)
        };
        let peer_file = home.join("agents/usage/accepted-limits-peers.json");
        let legacy = home.join("agents/limits-peers.json");
        let older = home.join("agents/usage/limits-peers.json");
        let peer_book = Book::read(if peer_file.exists() {
            &peer_file
        } else if legacy.exists() {
            &legacy
        } else {
            &older
        })
        .unwrap_or_default();
        let service = Self {
            home,
            file: Arc::new(kuvo_store::kept_file::KeptFile::new(file)),
            state: Arc::new(Mutex::new(saved)),
            cache_error,
            legacy: Arc::new(Mutex::new(legacy_cache)),
            settings,
            menu,
            name,
            key,
            tell: Arc::default(),
            told: Arc::default(),
            refreshing: Arc::default(),
            explicit_round: Arc::default(),
            explicit_sign_ins: Arc::default(),
            passive_due: Arc::default(),
            engine_successes: Arc::default(),
            ended_list_checks: Arc::default(),
            last_turn_save: Arc::default(),
            refresh_failed: Arc::default(),
            refresh_completed: Arc::default(),
            changes: tokio::sync::watch::channel(0).0,
            reset_permission: Arc::default(),
            peer_file: Arc::new(kuvo_store::kept_file::KeptFile::new(peer_file)),
            peer_book: Arc::new(Mutex::new(peer_book)),
            joined: Arc::default(),
            remote_refresh: tokio::sync::broadcast::channel(8).0,
            local_refresh: tokio::sync::broadcast::channel(8).0,
            turn_refresh: tokio::sync::broadcast::channel(128).0,
            codex_changes: Arc::default(),
            peer_passive_refresh: tokio::sync::watch::channel(0).0,
            counts: Arc::default(),
            count_reads: tokio::sync::broadcast::channel(128).0,
            antigravity: antigravity_plan_limits(),
        };
        // An accepted cap change (from Settings here or another computer) wakes the engine's
        // queue watcher promptly instead of waiting for its next periodic look.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let watch = service.clone();
            let mut settings = watch.settings.subscribe();
            runtime.spawn(async move {
                while settings.changed().await.is_ok() {
                    watch.changes.send_modify(|n| *n = n.wrapping_add(1));
                }
            });
        }
        service
    }
    /// Whether this resident reads and shows a service.
    pub fn reads(&self, service: &Provider) -> bool {
        self.antigravity || *service != Provider::Antigravity
    }
    #[cfg(test)]
    pub(crate) fn with_antigravity_limits(mut self) -> Self {
        self.antigravity = true;
        self
    }
    pub fn reset_permissions(&self, allowed: BTreeMap<String, bool>) {
        *self.reset_permission.lock().expect("reset permissions") = allowed;
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }
    /// Only accepted observations, not the projected zero after a window expires.
    pub fn plan_limit_reset(
        &self,
        provider: &str,
        model: &str,
        stopped_at: u64,
        model_scoped: bool,
    ) -> Option<u64> {
        self.state.lock().ok()?.entries.get(provider)?
            .reset_after(model, stopped_at, now(), model_scoped)
    }

    pub fn plan_identity(&self, provider: &str) -> Option<String> {
        Some(self.state.lock().ok()?.entries.get(provider)?.account.row(&self.key))
    }

    /// Every sign-in of the subscription `account` is one of, as the rows join them, its row's own
    /// first; itself alone where none is joined with it.
    fn joined_with(&self, account: &str, state: &Saved, now: u64) -> Vec<String> {
        if self.joined.lock().expect("joined sign-ins").is_none() {
            self.publish(state, now);
        }
        self.joined.lock().expect("joined sign-ins").as_ref()
            .and_then(|joined| joined.get(account).cloned())
            .unwrap_or_else(|| vec![account.to_owned()])
    }

    /// The account a turn on `entry` uses, as pauses meet it: its id, its accepted readings and
    /// the pauses set. A subscription signed in to in several ways is one account, so a pause set
    /// on its row, and a reading by any of its sign-ins, hold for each.
    fn held_account(&self, state: &Saved, entry: &Entry, caps: &mut Caps, now: u64) -> Option<(String, BTreeMap<String, Trail>)> {
        let account = entry.account.row(&self.key);
        let ids = self.joined_with(&account, state, now);
        let book = self.peer_book.lock().ok()?;
        let own = book.groups.get(&account).unwrap_or(&entry.trails).clone();
        if ids.len() < 2 {
            return Some((account, own));
        }
        caps.join(&account, &ids);
        let others = ids.iter().filter(|id| **id != account).filter_map(|id| {
            book.groups.get(id).or_else(|| state.entries.values().find(|other| other.account.row(&self.key) == *id).map(|other| &other.trails))
        });
        let trails = joined_trails(&entry.account.service, std::iter::once(&own).chain(others), now);
        Some((account, trails))
    }

    pub fn has_plan_caps(&self) -> bool {
        self.settings.pause_caps().is_some_and(|caps| caps.enabled())
    }

    pub fn plan_caps_enabled(&self, provider: &str, conversations: &[String]) -> bool {
        let Some(mut caps) = self.settings.pause_caps() else { return false; };
        let Ok(state) = self.state.lock() else { return false; };
        let account = state.entries.get(provider).map(|entry| entry.account.row(&self.key)).unwrap_or_default();
        if caps.enabled() {
            caps.join(&account, &self.joined_with(&account, &state, now()));
        }
        [300, 10080].into_iter().any(|minutes| caps.percent(&account, conversations, minutes).is_some())
    }

    /// Use the accepted window itself, never the UI's projected zero at reset.
    pub fn plan_cap(&self, provider: &str, model: &str, conversations: &[String]) -> Option<kuvo_engine::PlanCap> {
        self.plan_cap_at(provider, model, conversations, now())
    }

    fn plan_cap_at(&self, provider: &str, model: &str, conversations: &[String], now: u64) -> Option<kuvo_engine::PlanCap> {
        let mut caps = self.settings.pause_caps().filter(Caps::enabled)?;
        let state = self.state.lock().ok()?;
        let entry = state.entries.get(provider)?;
        if !entry.holds_at_caps() {
            return None;
        }
        let (account, trails) = self.held_account(&state, entry, &mut caps, now)?;
        let title = entry.cap_title();
        trails.values().filter_map(|trail| {
            let w = &trail.current;
            if !w.usable_at(now) || !entry.counts(w, model) {
                return None;
            }
            let (percent, from, whose) = caps.cap(&account, conversations, w.minutes?)?;
            (w.used * 100.0 + 1e-9 >= f64::from(percent)).then(|| kuvo_engine::PlanCap {
                account: title.clone(), window: w.title(), percent, resets_at: w.resets_at,
                window_key: w.limit_key(), account_key: account.clone(), minutes: w.minutes.unwrap_or_default(), read_at: w.read,
                from: Some(from.id().to_owned()), whose, name: None,
            })
        }).max_by_key(|cap| cap.resets_at.unwrap_or(u64::MAX))
    }

    /// The limit of `provider`'s plan that's used up for `model`, by the readings `plan_cap` decides
    /// on: its name and when it resets. Where more than one is, the one that lasts longest.
    pub fn used_up(&self, provider: &str, model: &str) -> Option<(String, Option<u64>)> {
        self.used_up_at(provider, model, now())
    }

    fn used_up_at(&self, provider: &str, model: &str, now: u64) -> Option<(String, Option<u64>)> {
        let mut caps = self.settings.pause_caps().unwrap_or_default();
        let state = self.state.lock().ok()?;
        let entry = state.entries.get(provider)?;
        if !entry.holds_at_caps() {
            return None;
        }
        let (_, trails) = self.held_account(&state, entry, &mut caps, now)?;
        trails.values().map(|trail| &trail.current)
            .filter(|w| w.usable_at(now) && entry.counts(w, model) && w.used + 1e-9 >= 1.0)
            .max_by_key(|w| w.resets_at.unwrap_or(u64::MAX))
            .map(|w| (w.title(), w.resets_at))
    }

    /// The plan's 5-hour and weekly limits as these conversations' caps meet them, by the readings
    /// `plan_cap` decides on; none where the account isn't read here.
    pub fn plan_meters(&self, provider: &str, model: &str, conversations: &[String]) -> Option<Vec<kuvo_engine::PlanMeter>> {
        self.plan_meters_at(provider, model, conversations, now())
    }

    fn plan_meters_at(&self, provider: &str, model: &str, conversations: &[String], now: u64) -> Option<Vec<kuvo_engine::PlanMeter>> {
        use kuvo_engine::{CapInForce, PlanMeter, PlanReading};
        let mut caps = self.settings.pause_caps()?;
        let state = self.state.lock().ok()?;
        let entry = state.entries.get(provider)?;
        let (account, trails) = self.held_account(&state, entry, &mut caps, now)?;
        Some([300, 10080].into_iter().map(|minutes| {
            let windows: Vec<&Window> = trails.values().map(|trail| &trail.current)
                .filter(|w| entry.holds_at_caps() && w.minutes == Some(minutes) && entry.counts(w, model))
                .collect();
            let used = windows.iter().filter(|w| w.usable_at(now)).map(|w| w.used).max_by(f64::total_cmp);
            PlanMeter {
                account: entry.cap_title(),
                minutes,
                reading: match used {
                    Some(used) => PlanReading::Used(used),
                    None if windows.iter().any(|w| w.expired(now)) => PlanReading::Resetting,
                    None => PlanReading::Unread,
                },
                cap: caps.cap(&account, conversations, minutes)
                    .map(|(percent, from, whose)| CapInForce { percent, from: from.id(), whose, name: None }),
            }
        }).collect())
    }

    /// A saved cap with no reset only clears on an accepted reading of that
    /// window showing room, or on a confirmed setting change. A missing or
    /// aged-out reading does not cause an automatic try.
    pub fn plan_cap_cleared(&self, provider: &str, conversations: &[String], held: &kuvo_engine::PlanCap) -> bool {
        self.plan_cap_cleared_at(provider, conversations, held, now())
    }

    fn plan_cap_cleared_at(&self, provider: &str, conversations: &[String], held: &kuvo_engine::PlanCap, now: u64) -> bool {
        let Ok(mut caps) = self.settings.read_pause_caps() else { return false; };
        if !caps.enabled() { return true; }
        let Ok(state) = self.state.lock() else { return false; };
        let Some(entry) = state.entries.get(provider) else { return false; };
        if !held.account_key.is_empty() && held.account_key != entry.account.row(&self.key) { return true; }
        let Some((account, trails)) = self.held_account(&state, entry, &mut caps, now) else { return false; };
        let Some(percent) = caps.percent(&account, conversations, held.minutes) else { return true; };
        trails.values().map(|t| &t.current).any(|w| {
            w.limit_key() == held.window_key && w.usable_at(now)
                && (w.read > held.read_at || percent > held.percent)
                && w.used * 100.0 + 1e-9 < f64::from(percent)
        })
    }

    /// Whether `provider`'s usage is read only while its agent runs (Antigravity, from agy's own
    /// server): what stopped at its limit is worth reading at once, while it still runs.
    pub fn read_while_running(&self, provider: &str) -> bool {
        self.state.lock().ok().and_then(|state| {
            state.entries.get(provider).map(|entry| entry.account.service == Provider::Antigravity)
        }).unwrap_or(false)
    }

    /// The account `provider` signs in with, as Usage lists it (its title, and its plan where it's
    /// read), and whether a try on it may cost money: a balance to spend, or extra usage.
    pub fn plan_account(&self, provider: &str) -> Option<(String, bool)> {
        let state = self.state.lock().ok()?;
        let entry = state.entries.get(provider)?;
        let pays = entry.facts.balance.is_some() || !entry.facts.extras.is_empty();
        drop(state);
        let title = self.account_display(provider, None).map(|(title, _)| title)?;
        Some((title, pays))
    }

    /// The setup-wide reading for this computer's already admitted sign-in.
    pub fn account_display(&self, provider: &str, mark: Option<&str>) -> Option<(String, Option<String>)> {
        let state = self.state.lock().ok()?;
        if mark.is_some_and(|mark| state.entries.get(provider).is_none_or(|e| e.account.sign_in != mark)) {
            return None;
        }
        self.names(&state).of(provider, mark)
    }

    /// As `account_display` says it now, for every account at once.
    pub fn account_names(&self) -> AccountNames {
        self.state.lock().map(|state| self.names(&state)).unwrap_or_default()
    }

    fn names(&self, state: &Saved) -> AccountNames {
        let answer = self.publish(state, now()).0;
        let listed = |key: &str| answer["data"][key].as_array().into_iter().flatten();
        let mut names = BTreeMap::new();
        let mut name = |provider: &Value, row: &Value| {
            if let Some(provider) = provider.as_str() {
                names.entry(provider.to_owned()).or_insert_with(|| {
                    Some((row["title"].as_str()?.to_owned(), row["currentPlan"].as_str().map(str::to_owned)))
                });
            }
        };
        for row in listed("rows") {
            for here in row["boxes"].as_array().into_iter().flatten().filter(|each| each["here"] == true) {
                name(&here["provider"], row);
            }
        }
        for row in listed("accounts") {
            name(&row["provider"], row);
        }
        AccountNames {
            sign_ins: state.entries.iter().map(|(provider, entry)| (provider.clone(), entry.account.sign_in.clone())).collect(),
            names,
        }
    }

    pub(super) fn order_rail(&self, usage: BTreeMap<String, TurnUse>) {
        let mut state = self.state.lock().expect("limits lock");
        if state.rail_use != usage {
            state.rail_use = usage;
            if self.file.exists()
                && self.cache_error.is_none()
                && let Ok(bytes) = serde_json::to_vec(&*state)
                && let Err(error) = self.file.save(&bytes)
            {
                eprintln!("Couldn't keep the usage rail's order: {error}");
            }
            drop(state);
            self.changes.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }
    pub fn reset_sign_ins(&self) -> Vec<(Account, String)> {
        let state = self.state.lock().expect("limits lock");
        state
            .ordered()
            .into_iter()
            .filter(|e| {
                e.account.service == Provider::Codex
                    || e.account.service == Provider::Claude && e.account.account.is_some()
            })
            .map(|e| (e.account.clone(), e.account.row(&self.key)))
            .collect()
    }
    pub fn here(&self) -> Value {
        json!({"key":self.key,"name":self.name,"here":true})
    }
    /// A completed turn demands a read of its own account, independently of
    /// the passive clock. The refresh owner coalesces bursts of turns.
    pub fn refresh_after_turn(&self, provider: &str) {
        let _ = self.turn_refresh.send(provider.to_owned());
    }

    pub fn row(&self, id: &str) -> Option<Value> {
        self.answer(now())["data"]["rows"]
            .as_array()?
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
    }
    /// The resident's eligible sign-in for a reset; an optional provider pins a previous offer.
    pub fn reset_account(
        &self,
        row: Option<&str>,
        provider: Option<&str>,
    ) -> Option<(Account, String)> {
        let state = self.state.lock().expect("limits lock");
        let mut candidates = state
            .ordered()
            .into_iter()
            .filter(|entry| {
                entry.account.service == Provider::Codex
                    || entry.account.service == Provider::Claude && entry.account.account.is_some()
            })
            .filter(|entry| provider.is_none_or(|p| p == entry.account.provider))
            .filter_map(|entry| {
                let id = entry.account.row(&self.key);
                row.is_none_or(|row| row == id).then_some((entry, id))
            })
            .collect::<Vec<_>>();
        if provider.is_none() {
            candidates.sort_by_key(|(entry, _)| {
                !entry.facts.extras.iter().any(|extra| {
                    matches!(extra, super::plan_facts::Extra::Resets { usable: true, .. })
                })
            });
        }
        candidates
            .first()
            .map(|(entry, id)| (entry.account.clone(), id.clone()))
    }
    pub fn describe(&self, zone: Option<&str>) -> String {
        self.describe_at(zone, now())
    }
    /// What `describe` says at `now`.
    pub fn describe_at(&self, zone: Option<&str>, now: u64) -> String {
        let answer = self.answer(now);
        super::plan_tool_words::describe(&self.name, &answer["data"]["rows"], now, zone)
    }
    /// The same of these accounts alone, by their rows' ids; none where none of them is read.
    pub fn describe_these(&self, zone: Option<&str>, ids: &[String]) -> Option<String> {
        let now = now();
        let mut rows = self.answer(now)["data"]["rows"].take();
        rows.as_array_mut()?.retain(|row| ids.iter().any(|id| row["id"] == **id));
        rows.as_array().is_some_and(|rows| !rows.is_empty())
            .then(|| super::plan_tool_words::describe(&self.name, &rows, now, zone))
    }
    /// What Insights may have counted the usage of the account with this row's id under.
    pub(super) fn counted_as(&self, account: &str) -> BTreeSet<String> {
        let answer = self.answer(now());
        let joined = self.joined.lock().expect("joined sign-ins").clone().unwrap_or_default();
        answer["data"]["rows"].as_array().into_iter().flatten()
            .map(|row| project::counted_as(row, &joined))
            .find(|ids| ids.contains(account))
            .unwrap_or_else(|| BTreeSet::from([account.to_owned()]))
    }
    /// Every account Usage reads, as an agent may name it.
    pub fn accounts_named(&self) -> Vec<super::used_words::Account> {
        super::used_words::accounts(&self.answer(now())["data"]["rows"])
    }
    /// Services whose accepted plan rows belong to each computer, in the
    /// same order as the limits answer; one title per service.
    pub fn computer_services(&self) -> kuvo_peers::routes::LimitServices {
        let answer = self.answer(now());
        let mut by_computer = kuvo_peers::routes::LimitServices::new();
        for row in answer["data"]["rows"].as_array().into_iter().flatten() {
            let Some(service) = row["service"].as_str() else {
                continue;
            };
            for place in row["boxes"].as_array().into_iter().flatten() {
                let key = if place["here"] == true {
                    "here"
                } else {
                    place["key"].as_str().unwrap_or_default()
                };
                let services = by_computer.entry(key.to_owned()).or_default();
                if !services.iter().any(|(id, _)| id == service) {
                    services.push((
                        service.to_owned(),
                        crate::account_names::plan_title(service),
                    ));
                }
            }
        }
        by_computer
    }
    /// A local maker's ended subscription still belongs to the currently active engine
    /// credential. Never attach a kept refusal to a replacement key or to a removed key.
    /// Accounts uses the current local credential, with explicit Go entitlement
    /// observations from other admitted holders of that same key.
    pub async fn ended_engine_subscriptions(&self, home: PathBuf) -> BTreeSet<String> {
        let Ok(Some(credentials)) = super::engine_readers::kept_credentials(home).await else {
            return BTreeSet::new();
        };
        let Some(accounts) = super::engine_readers::admitted_accounts(&credentials) else {
            return BTreeSet::new();
        };
        let state = self.state.lock().expect("limits lock");
        let book = self.peer_book.lock().expect("peer limits");
        let ended: BTreeSet<_> = accounts
            .iter()
            .filter(|account| {
                // A Console OAuth login may be perfectly valid without Go;
                // losing that product must not mark the whole Console login ended.
                if account.service == Provider::Opencode && account.provider != "opencode-go" {
                    return false;
                }
                let local = state
                    .entries
                    .get(&account.provider)
                    .filter(|entry| {
                        entry.account.account.is_none() && entry.account.sign_in == account.sign_in
                    })
                    .map(|entry| &entry.facts);
                engine_subscription_ended(account, local, &book)
            })
            .map(|account| account.provider.clone())
            .collect();
        // Opening Accounts is demand for a fresh entitlement. Coalesce repeated
        // catalog reads while the maker is unavailable or still says ended.
        let at = now();
        let mut checks = self.ended_list_checks.lock().expect("ended list checks");
        checks.retain(|provider, _| ended.contains(provider));
        let mut refresh = vec![];
        for account in accounts.iter().filter(|a| ended.contains(&a.provider)) {
            if checks.get(&account.provider).is_none_or(|(sign_in, checked)| {
                *sign_in != account.sign_in
                    || at.saturating_sub(*checked) >= super::readings::REFRESH_INTERVAL_MS
            }) {
                checks.insert(account.provider.clone(), (account.sign_in.clone(), at));
                refresh.push(account.row(&self.key));
            }
        }
        if !refresh.is_empty() {
            let _ = self.local_refresh.send(refresh);
        }
        ended
    }

    pub fn answer(&self, now: u64) -> Value {
        let state = self.state.lock().expect("limits lock");
        self.publish(&state, now).0
    }
}
pub use kuvo_store::now_ms_u64 as now;
