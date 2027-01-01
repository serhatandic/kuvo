//! One adapter instance per configured provider.

use crate::{
    account_check::{AccountStatus, CheckFailure, KnownAccount},
    accounts::{Account, Accounts, AgentKind, Provider},
    catalog::{ModelCache, Models},
    runtime::{AdapterCall, Adoption},
    session::{SessionContext, Thread},
    sign_in::{Attempt, Request},
};
use futures_util::future::BoxFuture;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

/// Display metadata from the same local sign-in check as its plan identity.
pub struct PlanSignIn {
    pub mark: String,
    pub identity: String,
    pub login: Option<String>,
}

/// A way to sign in (or out) that an agent doesn't offer here: said with its name where it's
/// answered (`words`), else as "This agent…".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotOffered {
    SignIn,
    Key,
    SignOut,
}

impl NotOffered {
    /// What it says of the agent named `agent`.
    pub fn words(self, agent: &str) -> String {
        match self {
            Self::SignIn => format!("{agent} signs in another way."),
            Self::Key => format!("{agent} doesn't take a key here."),
            Self::SignOut => format!("Sign out of {agent} where you signed in."),
        }
    }

    /// The one `error` is, if it's one.
    pub fn of(error: &io::Error) -> Option<Self> {
        error.get_ref()?.downcast_ref::<Self>().copied()
    }
}

impl std::fmt::Display for NotOffered {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::SignIn => "This agent signs in another way.",
            Self::Key => "This agent doesn't take a key here.",
            Self::SignOut => "This agent signs out another way.",
        })
    }
}

impl std::error::Error for NotOffered {}

/// An agent opened only so its usage can be read where it says it only while it runs (Antigravity:
/// `agy`'s quota server is up only while a conversation is open). Nothing is sent to it. `close`
/// ends it and removes the conversation it opened, leaving nothing in its list; dropped unclosed,
/// it's closed in the background.
pub struct UsageOpen {
    close: Option<BoxFuture<'static, ()>>,
}

impl UsageOpen {
    pub fn new(close: BoxFuture<'static, ()>) -> Self {
        Self { close: Some(close) }
    }

    pub async fn close(mut self) {
        if let Some(close) = self.close.take() {
            close.await;
        }
    }
}

impl Drop for UsageOpen {
    fn drop(&mut self) {
        if let Some(close) = self.close.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(close);
        }
    }
}

/// Native work that must end before this agent can take another turn.
/// Only these commands may be stopped for an explicit Send Now.
#[derive(Clone, PartialEq)]
pub struct TurnWait {
    /// One uninterrupted wait for the previous turn. Relisting its commands
    /// keeps this ID, starting another turn or changing servers ends it.
    pub turn: String,
    pub line: String,
    pub commands: Vec<String>,
}

pub type TurnReadiness = tokio::sync::watch::Receiver<Option<TurnWait>>;

pub trait Agent: Adoption {
    fn waiting_before_turn<'a>(&'a self, _session: &'a str) -> BoxFuture<'a, Option<TurnReadiness>> {
        Box::pin(async { None })
    }

    /// Opens it, without a prompt, only so its usage can be read now: where its usage is readable
    /// only while it runs, and it's signed in here. None elsewhere.
    fn open_for_usage(&self) -> AdapterCall<'_, Option<UsageOpen>> {
        Box::pin(async { Ok(None) })
    }

    /// The current plan sign-in's fingerprint and its stable, maker-specific account identity.
    /// A read-only local check, never a credential refresh.
    fn plan_sign_in(&self) -> BoxFuture<'_, Option<PlanSignIn>> {
        Box::pin(async { None })
    }

    /// The maker's stable account identity, never an email or a display label.
    /// Where a maker doesn't expose one, don't guess.
    fn account_identity(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { self.plan_sign_in().await.map(|sign_in| sign_in.identity) })
    }

    fn key_identity<'a>(&'a self, _key: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

    /// A maker's current plan windows, on demand. Adapters without a direct reader
    /// can still report the readings heard by a turn.
    fn read_plan_limits(
        &self,
        _explicit: bool,
    ) -> AdapterCall<'_, Option<crate::session::DirectPlanReading>> {
        Box::pin(async { Ok(None) })
    }

    /// The limit resets left, asked of the maker now, where it answers them apart from the
    /// limits. None where every reading of the limits says them too.
    fn read_plan_resets(
        &self,
    ) -> Option<AdapterCall<'_, Option<crate::session::DirectPlanReading>>> {
        None
    }

    /// A changed plan can expose a different catalog even for the same member.
    fn refresh_plan_models(&self) {}

    /// Consume the already journaled reset target with the same maker request ID.
    fn consume_plan_reset<'a>(
        &'a self,
        _identity: &'a str,
        _request: &'a str,
        _target: &'a str,
    ) -> AdapterCall<'a, crate::session::ResetOutcome> {
        Box::pin(async { Ok(crate::session::ResetOutcome::Failed) })
    }

    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>>;
    /// Optional extra detail for Accounts. A prompt never waits for a program's status command.
    fn sign_in_end<'a>(&'a self, status: &'a AccountStatus, _passive: bool) -> BoxFuture<'a, Option<u64>> {
        Box::pin(async { status.sign_in_ends_at })
    }

    fn models(&self, refresh: bool) -> AdapterCall<'_, Models>;

    /// Its models as far as they're known without starting it: as it last listed them, or as one
    /// that runs anyway says. Not complete where neither can say. (An agent whose `models` starts
    /// it where nothing is kept has a way of its own.)
    fn known_models(&self) -> AdapterCall<'_, Models> {
        self.models(false)
    }

    /// Its models, asked of the agent now however lately it listed them, and never with a turn.
    /// Unlike `models`, which a picker reads each time it opens, only a person's press (or an
    /// update just made) asks this. An agent that can't say without a turn answers `Unsupported`:
    /// its kept list then stays as old as it is.
    fn ask_models(&self) -> AdapterCall<'_, Models> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Models to choose explicitly for a turn, including every provider of a multi-provider maker.
    /// The picker can have a separate source for those models.
    fn choice_models(&self) -> AdapterCall<'_, Models> {
        self.models(false)
    }

    /// Whether a turn takes a message partway, as far as is known without one: what a client says
    /// of when one sent meanwhile is read. (`Thread::takes_steers` says it of the turn under way.)
    fn takes_steers(&self) -> bool {
        true
    }

    /// A title already written by the agent, without starting a process or making a request.
    fn conversation_title<'a>(&'a self, _store: &'a crate::session_store::SessionStore,
        _session: &'a str, _provider: &'a str, _directory: &'a Path) -> BoxFuture<'a, Option<String>> {
        Box::pin(async { None })
    }

    /// A tool-free answer outside any saved conversation, at the model's level (`variant`) where
    /// one is given. Dropping the call stops it.
    fn can_generate(&self) -> bool {
        false
    }
    fn generate<'a>(
        &'a self,
        _prompt: &'a str,
        _model: Option<&'a crate::session::ModelRef>,
    ) -> AdapterCall<'a, crate::generate::OneOff> {
        Box::pin(async { Err(std::io::ErrorKind::Unsupported.into()) })
    }

    /// A model alias whose actual model can differ on another account. Only explicit movement
    /// asks the maker to resolve it; ordinary catalog reads stay cheap.
    fn concrete_model<'a>(&'a self, _model: &'a str) -> AdapterCall<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }

    /// Files the native agent can take to the next computer. Others receive
    /// the portable history when their next turn starts.
    fn conversation_files(
        &self,
        _directory: &Path,
        _metadata: &serde_json::Value,
        _state: &crate::session::VendorState,
    ) -> crate::native_carry::Inventory {
        crate::native_carry::Inventory::Handover
    }
    fn conversation_item(
        &self,
        _directory: &Path,
        _metadata: &serde_json::Value,
        _state: &crate::session::VendorState,
        _name: &str,
    ) -> Option<PathBuf> {
        None
    }
    fn conversation_memory(
        &self,
        _directory: &Path,
        _metadata: &serde_json::Value,
        _state: &crate::session::VendorState,
    ) -> Option<(PathBuf, bool)> {
        None
    }
    fn conversation_roots(&self, _directory: &Path) -> Vec<PathBuf> {
        vec![]
    }

    /// Delete a native conversation held in the maker's database through its own API. One an
    /// `owner` had before the one it has now goes only where the maker's own record says it was
    /// made for that conversation.
    fn delete_native_conversation<'a>(
        &'a self,
        _directory: &'a Path,
        _native: &'a str,
        _owner: Option<&'a str>,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Prepare a durable native cut without changing the native history. The
    /// adapter applies the plan on its next start, before sending any prompt,
    /// and saves the resolved state. None means replay the retained rows.
    fn rewind_state(
        &self,
        _session: &str,
        _directory: &Path,
        _state: crate::session::VendorState,
        _removed: &[serde_json::Value],
    ) -> Option<crate::session::VendorState> {
        None
    }

    /// Open or resume the conversation identified by this Kuvo session. After
    /// adoption this returns the thread associated with any recovered holder.
    fn open_thread(&self, _context: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This agent doesn't run sessions here.",
            ))
        })
    }

    /// Conversations whose threads this adapter still holds (including adopted ones).
    fn open_sessions(&self) -> AdapterCall<'_, Vec<String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Native work not yet represented by the conversation's running tasks.
    fn keeps_working(&self, _session: &str) -> AdapterCall<'_, bool> {
        Box::pin(async { Ok(false) })
    }

    /// The conversation's own process let go, the conversation deleted: nothing of it keeps
    /// running, nor holds the folder it worked in.
    fn close_thread(&self, _session: &str) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Whether it summarizes its conversation when asked (not only by itself as it fills up).
    fn compacts(&self) -> bool {
        false
    }

    fn keep_account(&self) -> Duration {
        Duration::ZERO
    }

    fn remote_sign_in(&self) -> bool {
        false
    }

    /// The files its sign-in is kept in, wherever it was made: one changing is read again.
    fn sign_in_files(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    /// Local mark of the login an agent can refuse. A change allows one
    /// more try, but only a fresh status can confirm it is signed in.
    fn login_mark(&self) -> BoxFuture<'_, Option<String>> {
        self.account_identity()
    }

    /// Local identity even after a refusal. Agents with rotating login marks
    /// supply the stable account behind them, or None if it isn't known.
    fn login_identity(&self) -> BoxFuture<'_, Option<String>> {
        self.login_mark()
    }

    /// Its sign-in changed outside Kuvo: what still runs on the old one makes way once its turns
    /// end, never during one.
    fn sign_in_changed(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn sign_in(&self, _request: Request) -> AdapterCall<'_, Arc<dyn Attempt>> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                NotOffered::SignIn,
            ))
        })
    }

    /// Start any read-only model discovery after the native sign-in has been accepted.
    /// Must not wait for the model catalog itself.
    fn discover_signed_in_models(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }

    fn sign_in_with_key(&self, _key: String) -> AdapterCall<'_, ()> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                NotOffered::Key,
            ))
        })
    }

    fn sign_out(&self) -> AdapterCall<'_, ()> {
        Box::pin(async {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                NotOffered::SignOut,
            ))
        })
    }

    /// Checkpoint the vendor state and reserve the replay range of live turns.
    /// Keep the holder alive when the resident lets go of its controller.
    fn prepare_replacement(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Remove credentials the native agent keeps outside a managed account folder.
    fn remove_credentials(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Finish reading the current turn before returning from an intentional stop.
    /// Removal may call this again after a store operation is retried.
    fn shutdown(&self) -> AdapterCall<'_, ()>;

    /// Its program, and how it's updated (`program_updates`); none when it isn't the box's to.
    fn program(&self) -> Option<crate::program_updates::Definition> {
        None
    }

    /// Its program was updated: what runs the old one starts again once nothing uses it, and its
    /// models are asked anew.
    fn program_updated(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// Implemented once per vendor by rows 4.2–4.5. Create an independent
/// adapter for each account. A supplied home is its private managed folder;
/// with no supplied home, use the agent's native default sign-in. The
/// adapter owns protocol tasks and keeps recorded holders on resident exit.
pub trait Factory: Send + Sync {
    fn create(&self, account: &Account, home: Option<PathBuf>) -> io::Result<Arc<dyn Agent>>;
}

#[derive(Clone)]
pub struct Entry {
    pub account: Account,
    pub agent: Arc<dyn Agent>,
    known: Arc<KnownAccount>,
    pub(crate) model_cache: Arc<Mutex<ModelCache>>,
    pub(crate) sign_in_gate: Arc<Mutex<()>>,
}

impl Entry {
    pub(crate) fn admission(&self) -> io::Result<tokio::sync::OwnedMutexGuard<()>> {
        self.sign_in_gate.clone().try_lock_owned().map_err(|_| io::Error::new(
            io::ErrorKind::InvalidInput, "Finish or cancel the sign-in for this account first."
        ))
    }

    pub async fn status(&self, refresh: bool) -> Result<AccountStatus, CheckFailure> {
        self.known
            .read(refresh, || {
                let agent = self.agent.clone();
                async move { agent.probe_account().await }
            })
            .await
    }

    /// A local fingerprint matching the usage reader's admitted sign-in.
    pub async fn display_mark(&self, status: &AccountStatus) -> Option<String> {
        if !status.signed_in || status.unchecked { return None; }
        match self.account.kind {
            AgentKind::Claude | AgentKind::Codex => self.agent.plan_sign_in().await.map(|s| s.mark),
            _ => status.identity.clone(),
        }
    }

    pub async fn seen_signed_in(&self) -> bool {
        self.known.seen_signed_in().await
    }

    pub async fn known_status(&self) -> Option<AccountStatus> {
        self.known.current().await
    }

    pub(crate) async fn last_account_name(&self) -> Option<String> {
        let status = self.known.last_sign_in().await?;
        self.account.last_known(&status)
    }

    pub async fn credentials_changed(&self) {
        let mut models = self.model_cache.lock().await;
        self.known.reset().await;
        models.clear();
    }
}

#[derive(Clone, Default)]
pub struct Roster {
    entries: Vec<Entry>,
}

impl Roster {
    pub fn all(&self) -> &[Entry] {
        &self.entries
    }

    pub fn find(&self, provider: &Provider) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.account.provider() == *provider)
    }

    pub(crate) fn recovery_adapters(&self) -> HashMap<Provider, Arc<dyn Adoption>> {
        self.entries
            .iter()
            .map(|entry| {
                (
                    entry.account.provider(),
                    entry.agent.clone() as Arc<dyn Adoption>,
                )
            })
            .collect()
    }

    /// Reuse running instances when labels change. Only reconcile after the
    /// account index has been written successfully.
    pub async fn reconcile(
        &mut self,
        accounts: &Accounts,
        factories: &HashMap<AgentKind, Arc<dyn Factory>>,
    ) -> io::Result<()> {
        let records = accounts.all().await?;
        self.reconcile_from(accounts, factories, records).await
    }

    pub(crate) async fn reconcile_staged(
        &mut self,
        accounts: &Accounts,
        factories: &HashMap<AgentKind, Arc<dyn Factory>>,
        staged: &[Account],
    ) -> io::Result<()> {
        let mut records = accounts.all().await?;
        records.extend_from_slice(staged);
        self.reconcile_from(accounts, factories, records).await
    }

    pub(crate) async fn reconcile_startup(
        &mut self,
        accounts: &Accounts,
        factories: &HashMap<AgentKind, Arc<dyn Factory>>,
    ) -> io::Result<()> {
        let records = accounts.available_at_start().await;
        self.reconcile_from(accounts, factories, records).await
    }

    async fn reconcile_from(
        &mut self,
        accounts: &Accounts,
        factories: &HashMap<AgentKind, Arc<dyn Factory>>,
        records: Vec<crate::accounts::Account>,
    ) -> io::Result<()> {
        let mut next: Vec<Entry> = Vec::new();
        for account in records {
            let Some(factory) = factories.get(&account.kind) else {
                continue;
            };
            if next
                .iter()
                .any(|entry| entry.account.provider() == account.provider())
            {
                continue;
            }
            if let Some(existing) = self.find(&account.provider()) {
                next.push(Entry {
                    account,
                    agent: existing.agent.clone(),
                    known: existing.known.clone(),
                    model_cache: existing.model_cache.clone(),
                    sign_in_gate: existing.sign_in_gate.clone(),
                });
                continue;
            }
            let agent = {
                match factory.create(&account, accounts.home(&account)) {
                    Ok(agent) => agent,
                    Err(error) => {
                        for pending in &next {
                            if self.find(&pending.account.provider()).is_none() {
                                let _ = pending.agent.shutdown().await;
                            }
                        }
                        return Err(error);
                    }
                }
            };
            next.push(Entry {
                account,
                known: Arc::new(KnownAccount::new(agent.keep_account())),
                agent,
                model_cache: Arc::new(Mutex::new(ModelCache::default())),
                sign_in_gate: Arc::new(Mutex::new(())),
            });
        }

        let old = std::mem::replace(&mut self.entries, next);
        let mut failure = None;
        for entry in old {
            if self.find(&entry.account.provider()).is_none()
                && let Err(error) = entry.agent.shutdown().await
            {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
