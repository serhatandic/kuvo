use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

use http::StatusCode;
use kuvo_protocol::{JsonStatus, RouteSpec, routes::*, settings_pages::damaged::Rebuild};
use kuvo_server::{Access, DispatchRequest, Refusal, Registry, RouteReply};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use subtle::ConstantTimeEq;

use super::{
    Error, Grant, How, Item, Launch, Result, State, Vault, Who,
    activity::{Action, Activity, Entry, Filter},
    client::Clients,
    helper::millis,
    store::{Choice, missing},
};

pub(super) const CLIENTS_ONLY: &str = "Only the Kuvo app can do this.";

/// Why another computer, or an app reaching this one through it, isn't sent a saved value.
const VALUES_HERE_ONLY: &str = "Saved values never leave the computer that keeps them, so this one can’t be shown here.";

/// Whether the request came straight from this computer itself (its app's line, or its vault
/// socket), not over the relay or SSH from another computer, nor read on one's behalf.
pub(crate) fn on_this_computer(request: &DispatchRequest) -> bool {
    matches!(request.caller, kuvo_server::Caller::Local(kuvo_server::Transport::Http { internal: false, .. }))
}

/// A vault client proved by the original authenticated request. It can only
/// be constructed inside the vault, never from a transport field.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct VerifiedVaultClient(pub(super) String);

pub struct Resident {
    /// Itself, for work sent to its own thread.
    pub(super) me: Weak<Resident>,
    /// The vault's own thread (see `block`).
    pub(super) lane: kuvo_os::threads::Lane,
    local: Mutex<Local>,
    was_locked: std::sync::atomic::AtomicBool,
    pub(super) changes: tokio::sync::watch::Sender<u64>,
    pub(super) broker: super::broker::Broker,
    pub(super) fleet: OnceLock<Arc<super::copies::Fleet>>,
    pub(super) peers: OnceLock<kuvo_peers::setup_lists::Reader>,
    /// Who keeps an integration's token that another computer sent here (#5571): this computer's
    /// Marketplace, which seals it in this vault as if it had been entered here.
    token_keeper: OnceLock<TokenKeeper>,
    pub(crate) integrations: OnceLock<Weak<crate::marketplace::routes::MarketplaceService>>,
    pub(super) imports: Arc<super::import::Imports>,
    /// Tells the box's notice history (a title and a body).
    pub(super) tell: OnceLock<Teller>,
}

pub type Teller = Arc<dyn Fn(&str, String) + Send + Sync>;

/// Keeps a token another computer sent for integration `app` (its credential `name`), answering
/// with a status and, when refused, the reason in plain words.
pub type TokenKeeper = Arc<
    dyn Fn(String, String, zeroize::Zeroizing<String>) -> std::pin::Pin<Box<dyn std::future::Future<Output = (u16, String)> + Send>>
        + Send
        + Sync,
>;

pub(super) struct Local {
    pub(super) vault: Vault,
    pub(super) activity: Activity,
    pub(super) clients: Clients,
    pub(super) bots: PathBuf,
    // Shared by every client and item. Only mismatches take a place, for one minute.
    mismatches: std::collections::VecDeque<std::time::Instant>,
}

impl Resident {
    /// Only the resident's Keychain move calls this, on its own worker. No client
    /// or route can choose to use the move's comparison instead of the limited one.
    pub fn matches_moved_login(&self, id: &str, password: &str) -> Result<bool> {
        self.with(|local| {
            local.require_unlocked()?;
            let item = local.vault.item(id)?.ok_or_else(missing)?;
            if item.kind != super::Kind::Login { return Ok(false); }
            let values = local.vault.values_for_use(&item)?;
            Ok(values.get("password").is_some_and(|value| {
                bool::from(value.expose().as_bytes().ct_eq(password.as_bytes()))
            }))
        })
    }

    pub fn attach_computers(&self, peers: kuvo_peers::setup_lists::Reader) {
        let _ = self.peers.set(peers);
    }

    pub fn attach_person_waits(&self, waits: kuvo_agents::person_waits::PersonWaits) {
        self.broker.asks.attach_person_waits(waits);
    }

    pub fn attach_notices(&self, tell: Teller) {
        let _ = self.tell.set(tell);
    }

    pub(crate) fn computer_name(&self) -> Option<String> {
        let name = self.peers.get()?.view().roster.name.clone();
        (!name.is_empty()).then_some(name)
    }

    // Display-only names come from the current accepted roster, never from
    // grants or catalogues supplied by a client.
    pub(super) fn label_grants(&self, value: &mut Value) {
        let Some(peers) = self.peers.get() else { return };
        let view = peers.view();
        if let Some(grants) = value["grants"].as_array_mut() {
            for grant in grants {
                if !grant["who"]["project"].is_string() {
                    continue;
                }
                let name = match grant["computer"].as_str() {
                    None => Some(view.roster.name.as_str()),
                    Some(key) => kuvo_wire::keys::decode_exact::<32>(key).and_then(|key| {
                        if view.roster.here == Some(key) {
                            Some(view.roster.name.as_str())
                        } else {
                            view.roster.member(&key).map(|member| member.name.as_str())
                        }
                    }),
                };
                if let Some(name) = name.filter(|name| !name.is_empty()) {
                    grant["who"]["computerName"] = json!(name);
                }
            }
        }
    }

    /// What can be done here about the Vault's damaged records. None: they aren't damaged.
    pub(crate) async fn rebuilding(self: &Arc<Self>) -> Option<Rebuild> {
        match self.fleet.get() {
            Some(fleet) => fleet.rebuilding(self).await,
            None => Some(Rebuild::Unchecked),
        }
    }

    /// The name of the one other computer that keeps item `id`, where another one does.
    pub(super) fn kept_elsewhere(&self, id: &str) -> Option<String> {
        let holder = self.fleet.get()?.holder_elsewhere(id)?;
        let key = kuvo_wire::keys::decode_exact::<32>(&holder)?;
        let name = self.peers.get().and_then(|peers| peers.view().roster.member(&key).map(|member| member.name.clone()));
        Some(name.filter(|name| !name.is_empty()).unwrap_or_else(|| "another of your computers".into()))
    }

    pub(super) fn label_items(&self, value: &mut Value) {
        let Some(peers) = self.peers.get() else { return };
        let view = peers.view();
        if let Some(items) = value["items"].as_array_mut() {
            for item in items {
                let Some(key) = item["onlyOnComputer"].as_str() else { continue };
                if key == "here" || kuvo_wire::keys::decode_exact::<32>(key).is_some_and(|key| view.roster.here == Some(key)) {
                    if !view.roster.name.is_empty() { item["onlyOnComputerName"] = json!(view.roster.name); }
                    item["onlyOnComputerAway"] = json!(false);
                } else if let Some(key) = kuvo_wire::keys::decode_exact::<32>(key)
                    && let Some(member) = view.roster.member(&key)
                {
                    if !member.name.is_empty() { item["onlyOnComputerName"] = json!(member.name); }
                    item["onlyOnComputerAway"] = json!(!view.wakes_by_itself(&key) && (!view.relay_connected || view.standing(key, peers.now()).away()));
                }
            }
        }
    }

    pub fn new(
        home: &Path,
        mac: bool,
        launch: Launch,
        account: PathBuf,
        os_account: &Path,
        machine: Option<String>,
    ) -> Arc<Self> {
        Self::with_store(home, mac, account, os_account, machine, Vault::open(home, mac, launch))
    }

    pub fn new_fixture(home: &Path, account: PathBuf, os_account: &Path, machine: Option<String>) -> Arc<Self> {
        Self::with_store(home, false, account, os_account, machine, Vault::open_fixture(home))
    }

    /// A resident on a computer whose box can't reach a safe store (Linux
    /// without a Secret Service, a Mac without Kuvo Helper), for tests.
    #[cfg(test)]
    pub(crate) fn new_without_safe_store(home: &Path, account: PathBuf, os_account: &Path, machine: Option<String>) -> Arc<Self> {
        let vault = Vault::open_with_key(home, |folder| super::system_key::Store::with_file(folder, super::system_key::Missing));
        Self::with_store(home, false, account, os_account, machine, vault)
    }

    fn with_store(home: &Path, desktop: bool, account: PathBuf, os_account: &Path, machine: Option<String>, vault: Vault) -> Arc<Self> {
        let bots = std::env::var_os("KUVO_BOTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("bots"));
        let broker = super::broker::Broker::new(home, &bots, account, os_account, machine, desktop);
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            lane: kuvo_os::threads::Lane::new("kuvo-vault"),
            was_locked: false.into(),
            changes: vault.changes.clone(),
            local: Mutex::new(Local {
                vault,
                activity: Activity::new(home),
                clients: Clients::new(home),
                mismatches: Default::default(),
                bots,
            }),
            broker,
            fleet: OnceLock::new(),
            tell: OnceLock::new(),
            peers: OnceLock::new(),
            token_keeper: OnceLock::new(),
            integrations: OnceLock::new(),
            imports: super::import::Imports::new(),
        })
    }

    pub fn start_fleet(self: &Arc<Self>, setup: kuvo_setup::SetupHandle, peers: kuvo_peers::setup_lists::Reader, relay: kuvo_peers::relay::RelayHandle, owners: kuvo_peers::ownership::Handle) {
        if let Some(fleet) = super::copies::Fleet::start(self.clone(), setup, peers, relay, owners) {
            let _ = self.fleet.set(fleet);
        }
    }

    pub(super) fn vault_changed(&self) { self.changes.send_modify(|revision| *revision += 1); }

    /// Its items changed outside its own routes (an integration's credential kept or taken away,
    /// #5638): the Vault page that follows it reads again.
    pub(crate) fn note_changed(&self) { self.vault_changed(); }

    /// Who keeps an integration token sent here from another computer.
    pub fn keep_tokens_with(&self, keeper: TokenKeeper) {
        let _ = self.token_keeper.set(keeper);
    }

    pub(super) async fn keep_token(&self, app: String, name: String, token: zeroize::Zeroizing<String>) -> (u16, String) {
        match self.token_keeper.get() {
            Some(keeper) => keeper(app, name, token).await,
            None => (503, "Integrations aren’t ready on this computer yet.".into()),
        }
    }

    /// Sends integration `app`'s token to computer `to` (its key) over the vault's encrypted copy
    /// lane, and waits until that computer has kept it in its own vault, or says why it didn't.
    pub async fn send_token(&self, to: &str, app: &str, name: &str, token: &str) -> Result<()> {
        let fleet = self.fleet.get().ok_or_else(|| Error::refused(503, "This computer isn’t connected to your other computers yet."))?;
        fleet.send_token(to, app, name, token).await
    }

    /// Save a browser sign-in or another item after authenticating the actual
    /// client request. The same authority and durable copy path as Settings.
    pub async fn add_from_client(self: &Arc<Self>, request: &DispatchRequest, given: Map<String, Value>) -> Result<Value> {
        let request = request.clone();
        let by = self.block(move |local| local.client(&request)).await?;
        self.add_item(by, given).await
    }

    pub(crate) async fn approve_integration(self: &Arc<Self>, client: VerifiedVaultClient, id: Option<String>, given: Map<String, Value>) -> Result<Value> {
        let by = client.0;
        let Some(id) = id else { return self.add_chosen(by, given, Some(Vec::new())).await; };
        if let Some(fleet) = self.fleet.get().filter(|fleet| fleet.managed()) {
            return fleet.edit(self, by, super::copies::Edit::Change(id, given)).await;
        }
        let value = self.block(move |local| {
            local.require_unlocked()?;
            let item = local.vault.change_logged(&id, given, millis(), Some(by))?;
            Ok(json!({"item":item.public()}))
        }).await?;
        self.vault_changed();
        Ok(value)
    }

    pub(super) async fn add_item(self: &Arc<Self>, by: String, mut given: Map<String, Value>) -> Result<Value> {
        let chosen = chosen_who(given.remove("who"))?;
        if given.contains_key("replaceSaved") && (given.get("inlineKey") != Some(&Value::Bool(true))
            || !chosen.as_ref().is_some_and(Vec::is_empty)) {
            return Err(Error::refused(400, "Replace an item only from a save request."));
        }
        if given.get("inlineKey") == Some(&Value::Bool(true))
            && given.get("name").and_then(Value::as_str).zip(given.get("values")).is_some_and(|(name, values)| super::items::names_its_value(name, values))
        {
            return Err(Error::refused(400, "The name contains what you’re saving, and the agent is told the name. Rename it first."));
        }
        self.add_chosen(by, given, chosen).await
    }

    /// Adds an item with who may use it set in the same step, here and in every copy (`chosen`:
    /// each with its own Asks First, `[]` nobody but you; none: its default), so it's never open
    /// to anyone else even for a moment. A main computer older than `vault.run` would give its
    /// default instead, so a choice sent to one is refused, plainly.
    pub(super) async fn add_chosen(self: &Arc<Self>, by: String, given: Map<String, Value>, chosen: Option<Vec<Choice>>) -> Result<Value> {
        if let Some(fleet) = self.fleet.get().filter(|fleet| fleet.managed()) {
            return fleet.edit(self, by, super::copies::Edit::Add(given, chosen)).await;
        }
        self.add_local(by, given, chosen).await
    }

    /// Many new items, from an import: in one go where the setup's list takes them so. The answer
    /// for each, in their order.
    pub(super) async fn add_many(self: &Arc<Self>, by: String, given: Vec<(Map<String, Value>, Option<Vec<Choice>>)>) -> Vec<Result<super::Item>> {
        if let Some(fleet) = self.fleet.get().filter(|fleet| fleet.managed() && fleet.batches()) {
            let count = given.len();
            return match fleet.add_many(self, by, given).await {
                Ok(results) => results,
                Err(error) => (0..count).map(|_| Err(Error::refused(error.status, error.message.clone()))).collect(),
            };
        }
        if self.fleet.get().is_none_or(|fleet| !fleet.managed()) {
            let count = given.len();
            let added = self.block(move |local| {
                if !local.vault.made() {
                    local.activity.check(&[])?;
                    local.vault.make()?;
                }
                local.require_unlocked()?;
                local.vault.add_many_for(given, millis(), &by)
            }).await;
            self.vault_changed();
            return added.unwrap_or_else(|error| (0..count).map(|_| Err(Error::refused(error.status, error.message.clone()))).collect());
        }
        let mut results = Vec::with_capacity(given.len());
        for (given, chosen) in given {
            results.push(self.add_chosen(by.clone(), given, chosen).await.and_then(|reply| {
                serde_json::from_value(reply["item"].clone()).map_err(|_| Error::refused(503, "it couldn't be verified after saving."))
            }));
        }
        results
    }

    pub(super) async fn add_local(self: &Arc<Self>, by: String, given: Map<String, Value>, chosen: Option<Vec<Choice>>) -> Result<Value> {
        let value = self.block(move |local| {
            if !local.vault.made() {
                local.activity.check(&[])?;
                local.vault.make()?;
            }
            local.require_unlocked()?;
            let item = local.vault.add_for(given, millis(), Some(by), chosen.as_deref())?;
            Ok(json!({"item":item.public()}))
        }).await?;
        self.vault_changed();
        Ok(value)
    }

    pub(super) async fn keep_grant(self: &Arc<Self>, id: &str, who: Who, how: Option<How>, now: u64, activity: Vec<Entry>) -> Result<Vec<Grant>> {
        self.keep_grant_with_scope(id, who, how, now, activity, false).await
    }

    pub(super) async fn keep_grant_with_scope(self: &Arc<Self>, id: &str, who: Who, how: Option<How>, now: u64, activity: Vec<Entry>, replace_scope: bool) -> Result<Vec<Grant>> {
        if let Some(fleet) = self.fleet.get().filter(|fleet| fleet.managed()) {
            return fleet.grant(self, id, who, how, now, activity, replace_scope).await;
        }
        self.grant_local(id, who, how, now, activity, replace_scope).await
    }

    pub(super) async fn grant_local(self: &Arc<Self>, id: &str, who: Who, how: Option<How>, now: u64, activity: Vec<Entry>, replace_scope: bool) -> Result<Vec<Grant>> {
        let id = id.to_owned();
        let grants = self.block(move |local| {
            // A pending migration already carries the grants it will publish on reconnect.
            if local.vault.fleet_pending()?.iter().any(|change| change.migrated_from.as_ref() == Some(&id)) {
                return Err(Error::refused(409, "Kuvo is adding this item to the Vault list. Try again once it’s listed."));
            }
            local.vault.set_grant_with_scope(&id, who, how, now, activity, replace_scope)
        }).await?;
        self.vault_changed();
        Ok(grants)
    }

    async fn client_grant(self: &Arc<Self>, request: &DispatchRequest, verified: Option<&VerifiedVaultClient>) -> Result<Value> {
        let given = body(request);
        let (id, who) = given.get("item").and_then(Value::as_str).zip(given.get("who").and_then(who))
            .ok_or_else(|| Error::refused(400, "Choose an item, who may use it, and how."))?;
        super::check_id(id)?;
        let how = given.get("how").filter(|value| !value.is_null()).map(|value| serde_json::from_value::<How>(value.clone()))
            .transpose().map_err(|_| Error::refused(400, "A grant is “own” (on its own) or “ask” (asks each time), or null to take it away."))?;
        let replace_scope = given.get("replaceScope").map(|value| value.as_bool().ok_or_else(|| Error::refused(400, "Choose whether to replace the broad permission."))).transpose()?.unwrap_or(false);
        if replace_scope && (how.is_none() || !matches!(&who, Who::Bot{..} | Who::Project{..})) {
            return Err(Error::refused(400, "Choose a bot or project permission before limiting who can use this item."));
        }
        let now = millis();
        let (request_, verified_, id_, who_) = (request.clone(), verified.cloned(), id.to_owned(), who.clone());
        let (granted, said) = (how.is_some(), given.get("how").and_then(Value::as_str).map(str::to_owned));
        let entry = self.on_lane(move |resident| resident.with(|local| {
            let (request, verified, id, who) = (&request_, verified_.as_ref(), id_.as_str(), &who_);
            let by = local.client_as(request, verified)?;
            let item = if let Some(catalogue) = resident.fleet.get().map(|fleet| fleet.catalogue()).transpose()?.flatten() {
                catalogue.items.iter().find(|item| item.id == id).cloned().or(local.vault.item(id)?)
            } else { local.vault.item(id)? }.ok_or_else(missing)?;
            let bot = if let Who::Bot { bot } = who { Some(bot.clone()) } else { None };
            Entry::client(if granted { Action::Granted } else { Action::Ungranted }, Some(&item), bot, said, by, now)
        })).await?;
        let grants = self.keep_grant_with_scope(id, who, how, now, vec![entry], replace_scope).await?;
        let grants = if self.fleet.get().map(|fleet| fleet.catalogue()).transpose()?.flatten().is_some() { grants }
            else { self.block(|local| local.grants()).await? };
        let mut value = json!({"grants":grants});
        self.label_grants(&mut value);
        Ok(value)
    }

    async fn client_pause(self: &Arc<Self>, request: &DispatchRequest, verified: Option<&VerifiedVaultClient>) -> Result<Value> {
        use super::copies::PauseTarget;
        let given = body(request);
        let paused = given.get("paused").and_then(Value::as_bool)
            .ok_or_else(|| Error::refused(400, "Choose Pause or Resume."))?;
        let item = given.get("item").filter(|value| !value.is_null())
            .map(|value| value.as_str().ok_or_else(|| Error::refused(400, "Choose a vault item."))).transpose()?;
        let bot = given.get("bot").filter(|value| !value.is_null())
            .map(|value| value.as_str().filter(|bot| PauseTarget::valid_bot(bot))
                .ok_or_else(|| Error::refused(400, "Choose a bot or conversation."))).transpose()?;
        if item.is_some() && bot.is_some() { return Err(Error::refused(400, "Pause a bot or an item, not both.")); }
        if let Some(item) = item { super::check_id(item)?; }
        let target = if let Some(item) = item { PauseTarget::Item(item.into()) }
            else if let Some(bot) = bot { PauseTarget::Bot(bot.into()) }
            else { PauseTarget::All };
        let (request_, verified_, item_, bot_) = (request.clone(), verified.cloned(), item.map(str::to_owned), bot.map(str::to_owned));
        let entry = self.on_lane(move |resident| resident.with(|local| {
            let (request, verified, item) = (&request_, verified_.as_ref(), item_.as_deref());
            let by = local.client_as(request, verified)?;
            let metadata = if let Some(id) = item {
                let listed = resident.fleet.get().map(|fleet| fleet.catalogue()).transpose()?.flatten()
                    .and_then(|catalogue| catalogue.items.iter().find(|item| item.id == id).cloned());
                let listed = match listed.or(local.vault.item(id)?) {
                    // (Resuming one the list doesn't have adds it there again.)
                    None if let Some(fleet) = resident.fleet.get() => {
                        fleet.unlisted(local.vault.fleet_items()?)?.into_iter().map(|(item, _)| item).find(|item| item.id == id)
                    }
                    listed => listed,
                };
                Some(listed.ok_or_else(missing)?)
            } else { None };
            Entry::client(if paused { Action::Paused } else { Action::Resumed }, metadata.as_ref(),
                bot_, None, by, millis())
        })).await?;
        if let Some(fleet) = self.fleet.get().filter(|fleet| fleet.managed()) {
            fleet.pause(self, target, paused, vec![entry]).await?;
        } else {
            self.block(move |local| {
                if !local.vault.made() {
                    local.activity.check(&[])?;
                    local.vault.make()?;
                }
                local.vault.set_local_pause(target, paused, "Paused by you.", entry)
            }).await?;
            self.vault_changed();
        }
        self.block(|local| Ok(json!(local.state()?))).await
    }

    async fn client_activity(self: &Arc<Self>, request: &DispatchRequest, verified: Option<&VerifiedVaultClient>) -> Result<Value> {
        let (request_, verified_) = (request.clone(), verified.cloned());
        let by = self.block(move |local| local.client_as(&request_, verified_.as_ref())).await?;
        let filter = Filter::from_path(&request.path);
        if let Some(fleet) = self.fleet.get() { return fleet.activity(self, filter, by).await; }
        let mut rows = self.block(move |local| { local.vault.recover_if_pending()?; local.activity.list(filter, &by, millis()) }).await?;
        let name = self.broker.machine.clone().or_else(|| {
            let link: kuvo_store::link::Link = kuvo_store::link::read(&self.broker.home.join(kuvo_store::link::PATH))
                .inspect_err(|error| eprintln!("{error}")).ok()??;
            link.name
        }).unwrap_or_else(|| "This computer".into());
        for row in &mut rows { row["computer"] = json!(name); row["computerKey"] = json!("here"); }
        Ok(json!({"entries":rows}))
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> { self.changes.subscribe() }

    /// Work on the vault from outside this module, on the vault's own thread (see `block`): it
    /// may wait on the Keychain or Kuvo Helper for minutes, and must never hold an async worker.
    pub(crate) async fn with_vault<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Vault) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.block(move |local| work(&mut local.vault)).await
    }

    /// The same, for a test that has no runtime to wait on.
    #[cfg(test)]
    pub(crate) fn with_vault_now<T>(&self, work: impl FnOnce(&mut Vault) -> Result<T>) -> Result<T> {
        self.with(|local| work(&mut local.vault))
    }

    pub(super) fn stopped() -> Error {
        Error::refused(503, "The vault's resident stopped.")
    }

    pub(super) fn with<T>(&self, work: impl FnOnce(&mut Local) -> Result<T>) -> Result<T> {
        let mut local = self.local.lock().map_err(|_| Self::stopped())?;
        local.vault.prime()?;
        // (What waited for it goes on: while it's locked, the setup's main is told that this computer may
        // have had a list, and starts none.)
        let locked = local.vault.locked();
        if self.was_locked.swap(locked, std::sync::atomic::Ordering::Relaxed) && !locked {
            self.vault_changed();
        }
        local.vault.recover_if_pending()?;
        if let Some(fleet) = self.fleet.get() { fleet.prepare_access(&mut local.vault)?; }
        work(&mut local)
    }

    pub(super) fn holder_proof(&self, nonce: &str) -> Option<String> {
        self.with(|local| Ok(local.vault.unlock_proof("holder", nonce))).ok().flatten()
    }

    pub(super) fn proved_holder_client(&self, covered: &str, proof: &str) -> bool {
        self.with(|local| Ok(local.vault.proves_unlock("client", covered, proof))).unwrap_or(false)
    }

    pub(crate) async fn settings_client(&self, request: &DispatchRequest) -> Result<VerifiedVaultClient> {
        let request = request.clone();
        self.block(move |local| local.client(&request).map(VerifiedVaultClient)).await
    }

    pub fn register(self: &Arc<Self>, routes: &mut Registry) {
        super::ask_routes::register(self, routes);
        super::bitwarden::register(self, routes);
        super::fill::register(self, routes);
        super::import::register(self, routes);
        super::tools::register(self, routes);
        self.route::<get_kuvo_vault::Spec>(routes, |local, request, _, verified| {
            local.client_as(request, verified)?;
            let items = if local.vault.locked() {
                Vec::new()
            } else {
                local.vault.items()?.into_iter().filter(|item| !item.integration_credential()).map(|item| item.public()).collect::<Vec<Value>>()
            };
            let grants = local.grants()?;
            let state = local.state()?;
            Ok(json!({ "state": state, "items": items, "grants": grants }))
        });
        self.route::<post_kuvo_vault_unlock::Spec>(routes, |local, request, _, _verified| {
            if local.vault.made() && !local.vault.on_host() {
                let given = body(request);
                let key = given.get("key").and_then(Value::as_str).unwrap_or_default();
                if !local.vault.unlock_legacy(key)? {
                    return Err(Error::refused(403, "That isn't this vault's key."));
                }
            }
            Ok(json!(local.state()?))
        });
        // Kept for mixed-version clients, but never export a system-held key.
        self.route::<post_kuvo_vault_key::Spec>(routes, |local, request, _, verified| {
            if local.client_as(request, verified).is_err() && !local.clients.key_request(body(request)) {
                return Err(Error::refused(403, CLIENTS_ONLY));
            }
            Err(Error::refused(409, "This computer keeps its own vault key. Add an item to make the vault."))
        });
        self.route::<post_kuvo_vault_items::Spec>(routes, |local, request, _, verified| {
            let by = local.client_as(request, verified)?;
            if !local.vault.made() {
                // Avoid provisioning an empty vault when the first mutation's
                // existing audit journal already refuses it.
                local.activity.check(&[])?;
                local.vault.make()?;
            }
            local.require_unlocked()?;
            let item = local.vault.add_logged(body(request), millis(), Some(by))?;
            Ok(json!({ "item": item.public() }))
        });
        let resident = self.clone();
        routes.register::<post_kuvo_vault_ssh_key_check::Spec, _, _>(Access::Any, move |call| {
            let resident = resident.clone();
            async move {
                // No vault provisioning, recovery, replication or change notice for
                // validation. Only the caller's proof and the supplied text matter.
                if call.extension::<VerifiedVaultClient>().is_none() {
                    // The proof check takes the vault's lock: on the vault's own thread (see
                    // `block`). The key's own check below needs no lock.
                    let (worker, request) = (resident.clone(), call.request.clone());
                    resident.lane.run(move || {
                        let mut local = worker.local.lock()
                            .map_err(|_| Error::refused(503, "The vault's resident stopped."))?;
                        local.clients.client_without_unlock(&request, true)
                            .map(drop)
                            .ok_or_else(|| Error::refused(403, CLIENTS_ONLY))
                    })
                    .await
                    .map_err(|_| refusal(Error::refused(503, "The vault's resident stopped.")))?
                    .map_err(refusal)?;
                }
                let secret = super::Secret::new(call.body.private_key);
                tokio::task::spawn_blocking(move || {
                    typed::<post_kuvo_vault_ssh_key_check::Spec, 200>(
                        super::ssh_keys::SshDescription::check(secret)?
                    )
                }).await.map_err(|_| refusal(Error::refused(503, "The vault's resident stopped.")))?
            }
        });
        self.route::<patch_kuvo_vault_items_id::Spec>(routes, |local, request, id, verified| {
            let by = local.client_as(request, verified)?;
            local.require_unlocked()?;
            let item = local.vault.change_logged(id, body(request), millis(), Some(by))?;
            Ok(json!({ "item": item.public() }))
        });
        self.route::<delete_kuvo_vault_items_id::Spec>(routes, |local, request, id, verified| {
            let by = local.client_as(request, verified)?;
            local.require_unlocked()?;
            local.vault.remove_logged(id, Some(by), millis())?;
            Ok(json!({}))
        });
        self.route::<get_kuvo_vault_items_id_values::Spec>(routes, |local, request, id, verified| {
            // Values are shown only by the app on this computer: they never go to another
            // computer this way, only as a sealed copy in its own vault (vault-08.md).
            if !on_this_computer(request) {
                return Err(Error::refused(403, VALUES_HERE_ONLY));
            }
            let by = local.client_as(request,verified)?;
            local.require_unlocked()?;
            let item = local.vault.item(id)?.ok_or_else(missing)?;
            let values = local.vault.values(id)?;
            local.note(Action::Shown, Some(&item), None, None, by)?;
            Ok(json!({ "values": values.iter().map(|(field, value)| (field.clone(), json!(value.expose()))).collect::<Map<String, Value>>() }))
        });
        self.route::<post_kuvo_vault_items_id_same::Spec>(
            routes,
            |local, request, id, verified| {
                local.client_as(request, verified)?;
                local.require_unlocked()?;
                local.vault.item(id)?.ok_or_else(missing)?;
                let given = body(request);
                let asked = given
                    .get("values")
                    .and_then(Value::as_object)
                    .filter(|asked| !asked.is_empty() && asked.values().all(Value::is_string))
                    .ok_or_else(|| Error::refused(400, "Send {\"values\": {…}}."))?;
                let now = std::time::Instant::now();
                while local.mismatches.front().is_some_and(|at| now.duration_since(*at).as_secs() >= 60) {
                    local.mismatches.pop_front();
                }
                if local.mismatches.len() >= 10 {
                    return Err(Error::refused(429, "Too many unsuccessful comparisons. Try again in a minute."));
                }
                let values = local.vault.values(id)?;
                let same = asked.iter().all(|(field, asked)| {
                    values.get(field).is_some_and(|value| {
                        bool::from(
                            value
                                .expose()
                                .as_bytes()
                                .ct_eq(asked.as_str().unwrap_or_default().as_bytes()),
                        )
                    })
                });
                if !same {
                    local.mismatches.push_back(now);
                }
                Ok(json!({ "same": same }))
            },
        );
        self.route::<get_kuvo_vault_grants::Spec>(routes, |local, request, _, verified| {
            local.client_as(request, verified)?;
            Ok(json!({ "grants": local.grants()? }))
        });
        self.route::<post_kuvo_vault_grants::Spec>(routes, |local, request, _, verified| {
            let by = local.client_as(request,verified)?;
            let given = body(request);
            let (id, who) = given.get("item").and_then(Value::as_str).zip(given.get("who").and_then(who))
                .ok_or_else(|| Error::refused(400, "Send {\"item\", \"who\": {\"bot\"} or {\"project\"} or {\"everyone\": true}, \"how\": \"own\" | \"ask\" | null}."))?;
            super::check_id(id)?;
            let item = local.vault.item(id)?.ok_or_else(missing)?;
            let how = given.get("how").filter(|value| !value.is_null())
                .map(|value| serde_json::from_value::<How>(value.clone()))
                .transpose().map_err(|_| Error::refused(400, "A grant is “own” (on its own) or “ask” (asks each time), or null to take it away."))?;
            let bot = if let Who::Bot { bot } = &who { Some(bot.clone()) } else { None };
            let now = millis();
            let entry = Entry::client(if how.is_some() { Action::Granted } else { Action::Ungranted }, Some(&item), bot, given.get("how").and_then(Value::as_str).map(str::to_owned), by, now)?;
            local.vault.set_grant(id, who, how, now, vec![entry])?;
            Ok(json!({ "grants": local.grants()? }))
        });
        let resident = self.clone();
        routes.register::<post_kuvo_vault_rebuild::Spec, _, _>(Access::LocalApp, move |call| {
            let resident = resident.clone();
            async move {
                let confirm = call.body.confirm;
                let fleet = resident.fleet.get().ok_or_else(|| refusal(Error::refused(409, "There’s no setup list to rebuild from.")))?;
                let unavailable = fleet.rebuild(&resident, confirm).await.map_err(refusal)?;
                typed::<post_kuvo_vault_rebuild::Spec, 200>(json!({"rebuilt":confirm,"unavailable":unavailable.all}))
            }
        });
        let resident = self.clone();
        routes.register::<post_kuvo_vault_pause::Spec, _, _>(Access::Any, move |call| {
            let resident = resident.clone();
            async move {
                let answer = resident.client_pause(&call.request, call.extension::<VerifiedVaultClient>()).await?;
                typed::<post_kuvo_vault_pause::Spec, 200>(answer)
            }
        });
        let resident = self.clone();
        routes.register::<get_kuvo_vault_activity::Spec, _, _>(Access::Any, move |call| {
            let resident = resident.clone();
            async move {
                let answer = resident.client_activity(&call.request, call.extension::<VerifiedVaultClient>()).await?;
                typed::<get_kuvo_vault_activity::Spec, 200>(answer)
            }
        });
    }

    fn route<R>(
        self: &Arc<Self>,
        routes: &mut Registry,
        handle: fn(
            &mut Local,
            &DispatchRequest,
            &str,
            Option<&VerifiedVaultClient>,
        ) -> Result<Value>,
    ) where
        R: RouteSpec + JsonStatus<200>,
        <R as JsonStatus<200>>::Body: DeserializeOwned,
    {
        let resident = self.clone();
        routes.register::<R, _, _>(Access::Any, move |call| {
            let resident = resident.clone();
            let id = call
                .param("id")
                .and_then(|id| percent_encoding::percent_decode_str(id).decode_utf8().ok())
                .map_or_else(String::new, std::borrow::Cow::into_owned);
            async move {
                let path = call.request.path.split('?').next().unwrap_or_default();
                let method = &call.request.method;
                let add = method == http::Method::POST && path == "kuvo/vault/items";
                let edit = path.starts_with("kuvo/vault/items/") && !id.is_empty() && path.matches('/').count() == 3;
                let list = method == http::Method::GET && path == "kuvo/vault";
                let grants_list = method == http::Method::GET && path == "kuvo/vault/grants";
                if method == http::Method::POST && path == "kuvo/vault/grants" {
                    return typed::<R, 200>(resident.client_grant(&call.request, call.extension::<VerifiedVaultClient>()).await?);
                }
                if add {
                    let (request, verified) = (call.request.clone(), call.extension::<VerifiedVaultClient>().cloned());
                    let by = resident.block(move |local| local.client_as(&request, verified.as_ref())).await?;
                    return typed::<R, 200>(resident.add_item(by, body(&call.request)).await?);
                }
                if edit && let Some(fleet) = resident.fleet.get().filter(|fleet| fleet.managed()) {
                    let change = match *method {
                        http::Method::PATCH => Some(super::copies::Edit::Change(id.clone(), body(&call.request))),
                        http::Method::DELETE => Some(super::copies::Edit::Remove(id.clone())),
                        _ => None,
                    };
                    if let Some(change) = change {
                        let (request, verified) = (call.request.clone(), call.extension::<VerifiedVaultClient>().cloned());
                        let by = resident.block(move |local| local.client_as(&request, verified.as_ref())).await?;
                        // An item only another computer keeps is changed there, as that computer's
                        // own edit (#5646): always for an edit; a removal where it's asked to
                        // (`holder=1`; else it leaves the list, and that computer lets go of it
                        // when it's back).
                        let on_holder = matches!(change, super::copies::Edit::Change(..)) || call.request.path.split_once('?').is_some_and(|(_, query)| query.split('&').any(|pair| pair == "holder=1"));
                        // (A holder that's no longer one of your computers took the value with it:
                        // the item can only leave the list.)
                        let holder = fleet.holder_elsewhere(&id);
                        if on_holder && holder.as_ref().is_some_and(|holder| !fleet.in_setup(holder)) {
                            if matches!(change, super::copies::Edit::Change(..)) {
                                Err(Error::refused(409, "The computer that kept it is no longer one of yours, and its value went with it. Delete it, or add it again."))?;
                            }
                            return typed::<R, 200>(fleet.edit(&resident, by, change).await?);
                        }
                        if on_holder && let Some(holder) = holder {
                            let given = match change {
                                super::copies::Edit::Change(_, given) => Some(given),
                                _ => None,
                            };
                            return typed::<R, 200>(fleet.change_on_holder(&holder, &id, given, by).await?);
                        }
                        return typed::<R, 200>(fleet.edit(&resident, by, change).await?);
                    }
                }
                // On the vault's own thread, in order with its other work (see `block`).
                let worker = resident.clone();
                worker.lane.run(move || {
                    let mut value = resident.with(|local| {
                        handle(
                            local,
                            &call.request,
                            &id,
                            call.extension::<VerifiedVaultClient>(),
                        )
                    })?;
                    if let Some(fleet) = resident.fleet.get() {
                        if list {
                            let available = value["items"].as_array().cloned().unwrap_or_default();
                            let kept = resident.with(|local| if local.vault.locked() { Ok(Vec::new()) } else { local.vault.fleet_items() })?;
                            let unlisted = fleet.unlisted(kept)?;
                            if let Some(items) = fleet.listed(available, &unlisted)? { value["items"] = json!(items); }
                            for (item, why) in unlisted {
                                value["state"]["pausedItems"][item.id] = json!(why);
                            }
                        }
                        if (list || grants_list) && let Some(catalogue) = fleet.catalogue()? {
                            let mut grants = value["grants"].as_array().cloned().unwrap_or_default();
                            let listed = catalogue.by_id();
                            grants.retain(|grant| grant["item"].as_str().is_none_or(|id| !listed.contains_key(id)));
                            grants.extend(catalogue.grants.iter().map(|grant| serde_json::to_value(grant).expect("grant serializes")));
                            value["grants"] = json!(grants);
                        }
                    }
                    if list {
                        resident.label_items(&mut value);
                        if let Some(service) = resident.integrations.get().and_then(Weak::upgrade)
                            && let Some(items) = value["items"].as_array_mut()
                            && items.iter().any(|item| item["integrationOnly"] == true)
                        {
                            service.label_key_uses(items);
                        }
                    }
                    if list || grants_list { resident.label_grants(&mut value); }
                    if call.request.method != http::Method::GET { resident.vault_changed(); }
                    typed::<R, 200>(value)
                })
                .await
                .map_err(|_| refusal(Error::refused(503, "The vault's resident stopped.")))?
            }
        });
    }
}

pub(super) fn typed<R, const CODE: u16>(
    value: impl Serialize,
) -> std::result::Result<RouteReply<R>, Refusal>
where
    R: RouteSpec + JsonStatus<CODE>,
    <R as JsonStatus<CODE>>::Body: DeserializeOwned,
{
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map(RouteReply::json::<CODE>)
        .map_err(|_| {
            Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Couldn't encode the vault's answer.",
            )
        })
}

fn refusal(error: Error) -> Refusal {
    Refusal::new(
        StatusCode::from_u16(error.status).expect("vault refusal status"),
        error.to_string(),
    )
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        refusal(error)
    }
}

pub(super) fn body(request: &DispatchRequest) -> Map<String, Value> {
    let mut given: Map<String, Value> = serde_json::from_slice(&request.body).unwrap_or_default();
    // Only Marketplace may authorize a destination after testing the credential.
    given.remove("integrationApproval");
    given
}

/// Add's `who`: a list of `{bot}`, `{project}`, `{bots: true}` or `{everyone: true}`, each of
/// which may then use the new item on its own (`[]`: only you). Absent: My Bots.
fn chosen_who(given: Option<Value>) -> Result<Option<Vec<Choice>>> {
    let Some(given) = given.filter(|given| !given.is_null()) else { return Ok(None) };
    let refused = || Error::refused(400, "Say who may use it as a list, like [{\"bot\": \"bot_…\"}] ([] for only you), each with \"how\": \"ask\" where it asks first.");
    let mut chosen: Vec<Choice> = Vec::new();
    for each in given.as_array().ok_or_else(refused)? {
        let who = who(each).ok_or_else(refused)?;
        let how = match each.get("how") {
            None | Some(Value::Null) => How::Own,
            Some(how) => serde_json::from_value::<How>(how.clone()).map_err(|_| refused())?,
        };
        // (Named twice, it asks first if either says so.)
        match chosen.iter_mut().find(|choice| choice.who == who) {
            Some(choice) => if how == How::Ask { choice.how = How::Ask },
            None => chosen.push(Choice { who, how }),
        }
    }
    Ok(Some(chosen))
}

pub(super) fn who(value: &Value) -> Option<Who> {
    if let Some(bot) = value.get("bot").and_then(Value::as_str).filter(|bot| {
        bot.strip_prefix("bot_")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
    }) {
        return Some(Who::Bot { bot: bot.into() });
    }
    if let Some(project) = value
        .get("project")
        .and_then(Value::as_str)
        .filter(|path| std::path::Path::new(path).is_absolute())
    {
        let folder = super::identity::normalize(std::path::PathBuf::from(project));
        return Some(Who::Project { project: folder.to_str()?.to_owned() });
    }
    if value.get("bots").and_then(Value::as_bool) == Some(true) { return Some(Who::Bots { bots: true }); }
    (value.get("everyone").and_then(Value::as_bool) == Some(true))
        .then_some(Who::Everyone { everyone: true })
}

impl Local {
    pub(super) fn client(&mut self, request: &DispatchRequest) -> Result<String> {
        self.clients
            .client(&mut self.vault, request)
            .ok_or_else(|| Error::refused(403, CLIENTS_ONLY))
    }

    pub(super) fn client_as(
        &mut self,
        request: &DispatchRequest,
        verified: Option<&VerifiedVaultClient>,
    ) -> Result<String> {
        if let Some(client) = verified {
            Ok(client.0.clone())
        } else {
            self.client(request)
        }
    }

    pub(super) fn require_unlocked(&self) -> Result<()> {
        if self.vault.locked() {
            Err(self.vault.locked_error())
        } else {
            Ok(())
        }
    }

    pub(super) fn bot_here(&self, id: &str) -> bool {
        super::identity::Bot::read(&self.bots, id).is_some()
    }

    /// Every permission given, a bot's that isn't on this computer too (it lives on another one, or
    /// was deleted): what can't be seen can't be taken away.
    fn grants(&mut self) -> Result<Vec<Grant>> {
        self.vault.grants()
    }

    fn state(&mut self) -> Result<State> {
        let mut state = self.vault.state(true)?;
        if !self.vault.has_fleet_policy() {
            state.paused_bots.retain(|who, _| !who.starts_with("bot_") || self.bot_here(who));
        }
        Ok(state)
    }

    fn note(
        &mut self,
        what: Action,
        item: Option<&Item>,
        bot: Option<String>,
        how: Option<String>,
        by: String,
    ) -> Result<()> {
        self.activity
            .note(Entry::client(what, item, bot, how, by, millis())?)
    }
}
