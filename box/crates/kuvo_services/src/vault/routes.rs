use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use http::StatusCode;
use kuvo_protocol::{JsonStatus, RouteSpec, routes::*};
use kuvo_server::{Access, DispatchRequest, Refusal, Registry, RouteReply};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use subtle::ConstantTimeEq;

use super::{
    Error, Grant, How, Item, LOCKED, Launch, Result, State, Vault, Who,
    activity::{Action, Activity, Entry, Filter},
    client::Clients,
    helper::millis,
    store::missing,
};

pub(super) const CLIENTS_ONLY: &str = "Only Kuvo Code on your Mac or iPhone can do this.";

/// A vault client proved by the original authenticated request. It can only
/// be constructed inside the vault, never from a transport field.
#[derive(Clone)]
pub(crate) struct VerifiedVaultClient(String);

pub struct Resident {
    local: Mutex<Local>,
    changes: tokio::sync::watch::Sender<u64>,
    pub(super) broker: super::broker::Broker,
    fleet: OnceLock<Arc<super::copies::Fleet>>,
}

pub(super) struct Local {
    pub(super) vault: Vault,
    pub(super) activity: Activity,
    pub(super) clients: Clients,
    bots: PathBuf,
    gate: super::broker::Gate,
}

impl Resident {
    pub fn new(
        home: &Path,
        mac: bool,
        launch: Launch,
        account: PathBuf,
        os_account: &Path,
        machine: Option<String>,
    ) -> Arc<Self> {
        Self::with_store(home, account, os_account, machine, Vault::open(home, mac, launch))
    }

    pub fn new_fixture(home: &Path, account: PathBuf, os_account: &Path, machine: Option<String>) -> Arc<Self> {
        Self::with_store(home, account, os_account, machine, Vault::open_fixture(home))
    }

    fn with_store(home: &Path, account: PathBuf, os_account: &Path, machine: Option<String>, vault: Vault) -> Arc<Self> {
        let bots = std::env::var_os("KUVO_BOTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("bots"));
        let broker = super::broker::Broker::new(home, &bots, account, os_account, machine);
        Arc::new(Self {
            changes: tokio::sync::watch::channel(0).0,
            local: Mutex::new(Local {
                vault,
                activity: Activity::new(home),
                clients: Clients::new(home),
                bots,
                gate: broker.gate,
            }),
            broker,
            fleet: OnceLock::new(),
        })
    }

    pub fn start_fleet(self: &Arc<Self>, setup: kuvo_setup::SetupHandle, peers: kuvo_peers::setup_lists::Reader, relay: kuvo_peers::relay::RelayHandle) {
        if let Some(fleet) = super::copies::Fleet::start(self.clone(), setup, peers, relay) {
            let _ = self.fleet.set(fleet);
        }
    }

    pub(super) fn vault_changed(&self) { self.changes.send_modify(|revision| *revision += 1); }

    /// Save a browser sign-in or another item after authenticating the actual
    /// client request. The same authority and durable copy path as Settings.
    pub async fn add_from_client(self: &Arc<Self>, request: &DispatchRequest, given: Map<String, Value>) -> Result<Value> {
        let by = tokio::task::block_in_place(|| self.with(|local| local.client(request)))?;
        self.add_item(by, given).await
    }

    async fn add_item(self: &Arc<Self>, by: String, given: Map<String, Value>) -> Result<Value> {
        if let Some(fleet) = self.fleet.get().filter(|fleet| fleet.managed()) {
            return fleet.edit(self, by, super::copies::Edit::Add(given)).await;
        }
        let value = tokio::task::block_in_place(|| self.with(|local| {
            if !local.vault.made() {
                local.activity.check(&[])?;
                local.vault.make()?;
            }
            local.require_unlocked()?;
            let item = local.vault.add_logged(given, millis(), Some(by))?;
            Ok(json!({"item":item.public()}))
        }))?;
        self.vault_changed();
        Ok(value)
    }

    pub(super) async fn keep_grant(self: &Arc<Self>, id: &str, who: Who, how: Option<How>, now: u64, activity: Vec<Entry>) -> Result<Vec<Grant>> {
        if let Some(fleet) = self.fleet.get().filter(|fleet| fleet.managed())
            && let Some(catalogue) = fleet.catalogue()?
            && catalogue.items.iter().any(|item| item.id == id) {
            return fleet.grant(self, id, who, how, now, activity).await;
        }
        let grants = tokio::task::block_in_place(|| self.with(|local| local.vault.set_grant(id, who, how, now, activity)))?;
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
        let now = millis();
        let entry = tokio::task::block_in_place(|| self.with(|local| {
            let by = local.client_as(request, verified)?;
            let item = if let Some(catalogue) = self.fleet.get().map(|fleet| fleet.catalogue()).transpose()?.flatten() {
                catalogue.items.into_iter().find(|item| item.id == id).or(local.vault.item(id)?)
            } else { local.vault.item(id)? }.ok_or_else(missing)?;
            let bot = if let Who::Bot { bot } = &who { Some(bot.clone()) } else { None };
            Entry::client(if how.is_some() { Action::Granted } else { Action::Ungranted }, Some(&item), bot,
                given.get("how").and_then(Value::as_str).map(str::to_owned), by, now)
        }))?;
        let grants = self.keep_grant(id, who, how, now, vec![entry]).await?;
        let grants = if self.fleet.get().map(|fleet| fleet.catalogue()).transpose()?.flatten().is_some() { grants }
            else { tokio::task::block_in_place(|| self.with(|local| local.grants()))? };
        Ok(json!({"grants":grants}))
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> { self.changes.subscribe() }

    pub(crate) fn with_vault<T>(&self, work: impl FnOnce(&mut Vault) -> Result<T>) -> Result<T> {
        self.with(|local| work(&mut local.vault))
    }

    pub(crate) fn now_millis() -> u64 {
        millis()
    }

    pub(super) fn with<T>(&self, work: impl FnOnce(&mut Local) -> Result<T>) -> Result<T> {
        let mut local = self
            .local
            .lock()
            .map_err(|_| Error::refused(503, "The vault's resident stopped."))?;
        local.vault.prime()?;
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

    pub(crate) fn settings_client(&self, request: &DispatchRequest) -> Result<VerifiedVaultClient> {
        self.with(|local| local.client(request).map(VerifiedVaultClient))
    }

    pub fn register(self: &Arc<Self>, routes: &mut Registry) {
        super::ask_routes::register(self, routes);
        super::fill::register(self, routes);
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
        self.route::<post_kuvo_vault_pause::Spec>(routes, |local, request, _, verified| {
            let by = local.client_as(request, verified)?;
            let given = body(request);
            let paused = given.get("paused").and_then(Value::as_bool) == Some(true);
            let bot = given
                .get("bot")
                .and_then(Value::as_str)
                .filter(|bot| {
                    (1..=100).contains(&bot.len())
                        && bot
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                })
                .map(str::to_owned);
            let entry = Entry::client(
                if paused {
                    Action::Paused
                } else {
                    Action::Resumed
                },
                None,
                bot.clone(),
                None,
                by,
                millis(),
            )?;
            local.vault.set_paused(paused, bot.as_deref(), "Paused by you.", entry)?;
            Ok(json!(local.state()?))
        });
        self.route::<get_kuvo_vault_activity::Spec>(routes, |local, request, _, verified| {
            let by = local.client_as(request, verified)?;
            let query = request.path.split_once('?').map_or("", |(_, query)| query);
            let mut filter = Filter::default();
            for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                match key.as_ref() {
                    "item" if filter.item.is_none() => filter.item = Some(value.into_owned()),
                    "bot" if filter.bot.is_none() => filter.bot = Some(value.into_owned()),
                    "session" if filter.session.is_none() => {
                        filter.session = Some(value.into_owned())
                    }
                    "before" if filter.before.is_none() => {
                        filter.before = value.parse().ok().filter(|n: &f64| !n.is_nan())
                    }
                    "limit" if filter.limit.is_none() => {
                        filter.limit = value.parse().ok().filter(|n: &f64| !n.is_nan())
                    }
                    _ => (),
                }
            }
            local.vault.recover_if_pending()?;
            Ok(json!({ "entries": local.activity.list(filter, &by, millis())? }))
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
                    let by = tokio::task::block_in_place(|| resident.with(|local| local.client_as(&call.request, call.extension::<VerifiedVaultClient>())))?;
                    return typed::<R, 200>(resident.add_item(by, body(&call.request)).await?);
                }
                if edit && let Some(fleet) = resident.fleet.get().filter(|fleet| fleet.managed()) {
                    let change = match *method {
                        http::Method::PATCH => Some(super::copies::Edit::Change(id.clone(), body(&call.request))),
                        http::Method::DELETE => Some(super::copies::Edit::Remove(id.clone())),
                        _ => None,
                    };
                    if let Some(change) = change {
                        let by = tokio::task::block_in_place(|| resident.with(|local| local.client_as(&call.request, call.extension::<VerifiedVaultClient>())))?;
                        return typed::<R, 200>(fleet.edit(&resident, by, change).await?);
                    }
                }
                tokio::task::spawn_blocking(move || {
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
                            if let Some(items) = fleet.listed(available)? { value["items"] = json!(items); }
                        }
                        if (list || grants_list) && let Some(catalogue) = fleet.catalogue()? {
                            let mut grants = value["grants"].as_array().cloned().unwrap_or_default();
                            grants.retain(|grant| !catalogue.items.iter().any(|item| grant["item"] == item.id));
                            grants.extend(catalogue.grants.into_iter().map(|grant| serde_json::to_value(grant).expect("grant serializes")));
                            value["grants"] = json!(grants);
                        }
                    }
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
    serde_json::from_slice(&request.body).unwrap_or_default()
}

fn who(value: &Value) -> Option<Who> {
    if let Some(bot) = value.get("bot").and_then(Value::as_str).filter(|bot| {
        bot.strip_prefix("bot_")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
    }) {
        return Some(Who::Bot { bot: bot.into() });
    }
    if let Some(project) = value
        .get("project")
        .and_then(Value::as_str)
        .filter(|path| path.starts_with('/'))
    {
        let mut parts = Vec::new();
        for part in project.split('/') {
            match part {
                "" | "." => (),
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        return Some(Who::Project {
            project: format!("/{}", parts.join("/")),
        });
    }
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

    fn require_unlocked(&self) -> Result<()> {
        if self.vault.locked() {
            Err(Error::refused(423, LOCKED))
        } else {
            Ok(())
        }
    }

    fn bot_here(&self, id: &str) -> bool {
        super::identity::Bot::read(&self.bots, id).is_some()
    }

    fn grants(&mut self) -> Result<Vec<Grant>> {
        Ok(self
            .vault
            .grants()?
            .into_iter()
            .filter(|grant| !matches!(&grant.who, Who::Bot { bot } if !self.bot_here(bot)))
            .collect())
    }

    fn state(&mut self) -> Result<State> {
        let mut state = self.vault.state(self.gate.agents)?;
        state
            .paused_bots
            .retain(|who, _| !who.starts_with("bot_") || self.bot_here(who));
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

impl kuvo_setup::backup::vault::VaultBackend for Resident {
    fn holds_vault(&self) -> bool {
        true
    }

    fn state(&self) -> kuvo_setup::backup::Result<kuvo_setup::backup::vault::VaultState> {
        let state = self
            .with(|local| {
                local.vault.items()?;
                local.vault.grants()?;
                local.state()
            })
            .map_err(backup_error)?;
        Ok(kuvo_setup::backup::vault::VaultState {
            made: state.made,
            locked: state.locked,
            tampered: state.tampered,
            generations: state.generations,
        })
    }

    fn items(&self) -> kuvo_setup::backup::Result<Vec<kuvo_setup::backup::vault::VaultItem>> {
        self.with(|local| local.vault.items())
            .map_err(backup_error)?
            .into_iter()
            .map(|item| {
                let mut metadata = serde_json::to_value(&item)?
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                for field in ["id", "name", "fields", "fleetSetup", "revision", "localOriginal"] {
                    metadata.remove(field);
                }
                Ok(kuvo_setup::backup::vault::VaultItem {
                    id: item.id,
                    name: item.name,
                    fields: item.fields,
                    metadata,
                })
            })
            .collect()
    }

    fn values(
        &self,
        id: &str,
    ) -> kuvo_setup::backup::Result<std::collections::BTreeMap<String, String>> {
        Ok(self
            .with(|local| local.vault.values(id))
            .map_err(backup_error)?
            .into_iter()
            .map(|(field, value)| (field, value.expose().to_owned()))
            .collect())
    }

    fn import_item(
        &self,
        item: kuvo_setup::backup::vault::VaultExportItem,
    ) -> kuvo_setup::backup::Result<()> {
        let mut given = item.metadata;
        if given.get("onlyOnComputer").is_some_and(Value::is_string) { given.insert("onlyHere".into(), Value::Bool(true)); }
        given.insert("name".into(), Value::String(item.name));
        given.insert("values".into(), serde_json::to_value(item.values)?);
        self.with(|local| {
            if !local.vault.made() { local.vault.make()?; }
            local.vault.add(given, millis()).map(|_| ())
        }).map_err(backup_error)?;
        self.vault_changed();
        Ok(())
    }
}

fn backup_error(error: Error) -> kuvo_setup::backup::Error {
    kuvo_setup::backup::Error::Detail(error.to_string())
}
