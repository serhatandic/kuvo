//! Read the local OpenCode catalog and apply the conversation's model rules.

mod cache;
mod early;
pub(crate) mod elsewhere;
mod place;
mod plan;
mod sign_in_files;
pub mod signed;
pub(crate) mod order;
#[cfg(test)]
mod picker_catalog;
pub(crate) mod kept;
pub(crate) use cache::CatalogCache;
pub(crate) use place::list_headers;
pub use sign_in_files::SignInFiles;

use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use http::{HeaderMap, StatusCode};
use kuvo_protocol::routes::{
    get_kuvo_models_offered as offered, get_kuvo_sessions_models as route,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Engine, LocalSessions, api, disk,
    lifetime::{Demand, Lease},
    model_preferences,
    sessions::{self, Session},
};

const CATALOG_WAIT: Duration = Duration::from_secs(5);

/// OpenCode integrations for search tools, rather than model providers.
pub fn is_search_integration(id: &str) -> bool {
    matches!(id, "exa" | "firecrawl" | "parallel" | "tavily" | "tinyfish")
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct ModelRef {
    #[serde(rename = "providerID")]
    pub provider: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) variant: Option<String>,
}

#[derive(Serialize)]
pub struct ModelSpeed {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Deserialize)]
struct Listed {
    #[serde(flatten)]
    identity: ModelRef,
    name: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    enabled: Option<bool>,
    #[serde(default)]
    variants: Vec<Value>,
    #[serde(default)]
    speeds: Vec<Value>,
    #[serde(default)]
    time: Value,
    #[serde(default)]
    family: Value,
    #[serde(default, rename = "type")]
    kind: Value,
    #[serde(default)]
    cost: Value,
    status: Option<String>,
    hidden: Option<bool>,
}

impl Listed {
    fn name(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.identity.id)
    }

    fn retiring(&self) -> bool {
        self.status.as_deref() == Some("deprecated")
    }

    /// One a conversation is offered on.
    fn chats(&self) -> bool {
        !self.retiring() && self.hidden != Some(true) && self.kind.as_str().is_none_or(|kind| kind == "chat")
    }

    fn free(&self) -> bool {
        if self.identity.provider != "opencode" {
            return false;
        }
        let costs = self
            .cost
            .as_array()
            .map_or_else(|| std::slice::from_ref(&self.cost), Vec::as_slice);
        (!costs.is_empty()
            && costs.iter().all(|cost| {
                cost["input"].as_f64() == Some(0.0) && cost["output"].as_f64() == Some(0.0)
            }))
            || self
                .name()
                .rsplit_once(char::is_whitespace)
                .is_some_and(|(_, end)| end.eq_ignore_ascii_case("free"))
    }

    fn picker_order<'a>(rows: &[&'a Self]) -> Vec<&'a Self> {
        order::ordered(rows.iter().copied(), |model| order::Model {
            provider: &model.identity.provider,
            id: &model.identity.id,
            name: model.name(),
            released: model.time["released"].as_i64(),
            family: model.family.as_str(),
            kind: model.kind.as_str(),
        })
    }

    fn picker_row(&self) -> Value {
        let mut seen = BTreeSet::new();
        let speeds = self
            .speeds
            .iter()
            .filter_map(|speed| {
                let id = speed["id"]
                    .as_str()
                    .filter(|id| model_preferences::speed_id(id) && seen.insert(*id))?;
                let text = |key| {
                    speed[key]
                        .as_str()
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                };
                let mut row = json!({"id": id, "name": text("name").unwrap_or(id)});
                if let Some(description) = text("description") {
                    row["description"] = json!(description);
                }
                Some(row)
            })
            .collect::<Vec<_>>();
        let mut model = json!({
            "providerID": self.identity.provider, "id": self.identity.id,
            "name": self.name(), "side": "engine", "aliases": self.aliases,
            "efforts": self.variants.iter().filter_map(|variant| variant["id"].as_str()).collect::<Vec<_>>(),
        });
        if self.retiring() {
            model["retiring"] = json!(true);
        }
        if self.hidden == Some(true) {
            model["hidden"] = json!(true);
        }
        if self.free() {
            model["free"] = json!(true);
        }
        if !speeds.is_empty() {
            model["speeds"] = json!(speeds);
        }
        model
    }
}

#[derive(Deserialize)]
struct Provider {
    id: String,
}

#[derive(Deserialize)]
struct Account {
    id: String,
    name: Option<String>,
    #[serde(default)]
    methods: Vec<MethodEntry>,
    #[serde(default)]
    connections: Vec<Value>,
    #[serde(default)]
    metadata: Value,
}

impl Account {
    fn name(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.id)
    }

    fn shown(&self) -> Value {
        json!({ "id": self.id, "name": self.name() })
    }

    fn sign_in_methods(&self) -> impl Iterator<Item = &MethodEntry> {
        self.methods
            .iter()
            .filter(|method| match method.kind.as_str() {
                "oauth" => {
                    !(self.id == "openai" && method.id.starts_with("chatgpt"))
                }
                "key" | "external" => true,
                _ => false,
            })
    }

    fn needs_key(&self) -> bool {
        self.sign_in_methods().next().is_some()
            && self.sign_in_methods().all(|method| method.kind == "key")
    }
}

#[derive(Deserialize)]
struct MethodEntry {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    id: String,
}

struct Plan {
    name: &'static str,
    agent: &'static str,
    provider: &'static str,
}

impl Plan {
    fn of(provider: &str) -> Option<Self> {
        match provider {
            "openai" => Some(Self {
                name: "ChatGPT",
                agent: "Codex",
                provider: "codex-cli",
            }),
            _ => None,
        }
    }
}

struct Catalog {
    providers: Vec<Provider>,
    models: Vec<Listed>,
    accounts: Vec<Account>,
    // An absent reply and a reply that says there is no default carry different evidence.
    fallback: Option<Option<ModelRef>>,
}

impl Catalog {
    async fn read(lease: &Lease, directory: &str) -> Option<(Self, kept::Raw)> {
        let mut headers = HeaderMap::new();
        if !directory.is_empty() {
            headers.insert(
                "x-opencode-directory",
                api::segment(directory).parse().ok()?,
            );
        }
        // Since OpenCode 2.4.4, a cold Location activates its plugins in the
        // background. An early model response can omit configured providers
        // (even while the free default is present). The plugin inventory is
        // published after activation, so wait for it before reading this folder.
        tokio::time::timeout(CATALOG_WAIT, async {
            loop {
                match lease.get_data::<Vec<Value>>("api/plugin", &headers, CATALOG_WAIT).await {
                    Ok(rows) if !rows.is_empty() => return Some(()),
                    Ok(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    // Older servers without the inventory endpoint loaded their
                    // models as part of initializing the Location.
                    Err(error) if error.status() == Some(StatusCode::NOT_FOUND) => return Some(()),
                    Err(_) => return None,
                }
            }
        }).await.ok()??;
        let (providers, models, accounts, fallback) = tokio::join!(
            lease.get_data::<Vec<Value>>("api/provider", &headers, CATALOG_WAIT),
            lease.get_data::<Vec<Value>>("api/model", &headers, CATALOG_WAIT),
            lease.get_data::<Vec<Value>>("api/integration", &headers, CATALOG_WAIT),
            lease.get_data::<Value>("api/model/default", &headers, CATALOG_WAIT),
        );
        let raw = kept::Raw {
            providers: providers.ok()?,
            models: models.ok()?,
            accounts: accounts.ok()?,
            fallback: fallback.ok(),
        };
        let catalog = Self::parse(raw.clone())?;
        Some((catalog, raw))
    }

    /// The list OpenCode last gave or what stands in for it, while it isn't running.
    async fn kept(engine: &Engine) -> Option<Self> {
        let mut raw = engine.catalogs.kept(engine).await?;
        // A kept nonempty list with no default has never chosen a model for a new
        // conversation: that choice needs a live list or an explicit model from the client.
        // Preserve the null only for the confirmed-empty list, where it proves no model runs.
        if raw.fallback.as_ref().is_some_and(Value::is_null)
            && (!raw.providers.is_empty() || !raw.models.is_empty())
        {
            raw.fallback = None;
        }
        Self::parse(raw)
    }

    fn parse(raw: kept::Raw) -> Option<Self> {
        let no_rows = raw.providers.is_empty() && raw.models.is_empty();
        let providers: Vec<Provider> = entries(raw.providers);
        let models: Vec<Listed> = entries(raw.models);
        let accounts: Vec<Account> = entries(raw.accounts);
        // All three model routes confirmed an empty list and no default, with a loaded account
        // list. A connected provider whose models haven't loaded yet is still unknown.
        let empty = no_rows
            && raw.fallback.as_ref().is_some_and(Value::is_null)
            && !accounts.is_empty()
            && accounts.iter().all(|account| {
                account.connections.is_empty()
                    || account.metadata["source"] == "mcp"
                    || is_search_integration(&account.id)
            });
        if !empty
            && (providers.is_empty() || !models.iter().any(|model| model.enabled != Some(false)))
        {
            return None;
        }
        Some(Self {
            providers,
            models,
            accounts,
            fallback: raw.fallback.map(|value| {
                serde_json::from_value::<ModelRef>(value)
                    .ok()
                    .map(|mut model| {
                        model.variant = None;
                        model
                    })
            }),
        })
    }

    fn available(&self, provider: &str, listed: bool) -> bool {
        let account = self.account(provider);
        let signed_in = account.is_some_and(|account| !account.connections.is_empty());
        if provider == "opencode" && account.is_some() {
            listed || signed_in
        } else {
            self.providers.iter().any(|ready| ready.id == provider)
                || signed_in
                || account.is_none_or(|account| account.methods.is_empty())
        }
    }

    fn account(&self, provider: &str) -> Option<&Account> {
        self.accounts
            .iter()
            .rev()
            .find(|account| account.id == provider)
    }

    fn picker_provider(&self, provider: &str) -> Value {
        let name = self.account(provider).map_or(provider, Account::name);
        json!({
            "id": provider, "name": name,
            "group": {"id": "opencode", "name": "OpenCode", "heading": format!("{name} · through OpenCode")}
        })
    }

    fn offered(&self) -> Vec<&Listed> {
        const FEATURED: &[&str] = &[
            "openai",
            "github-copilot",
            "anthropic",
            "google",
            "xai",
            "openrouter",
            "opencode",
            "deepseek",
            "mistral",
            "groq",
        ];
        let rank = |id: &str| {
            FEATURED
                .iter()
                .position(|featured| id == *featured)
                .unwrap_or(FEATURED.len())
        };
        let mut rows = self
            .models
            .iter()
            .filter(|model| {
                model.enabled != Some(false) && self.available(&model.identity.provider, true)
            })
            .collect::<Vec<_>>();
        rows.sort_by(|a, b| {
            let provider_a = &a.identity.provider;
            let provider_b = &b.identity.provider;
            rank(provider_a)
                .cmp(&rank(provider_b))
                .then_with(|| provider_a.encode_utf16().cmp(provider_b.encode_utf16()))
                .then_with(|| {
                    b.time["released"]
                        .as_f64()
                        .unwrap_or_default()
                        .total_cmp(&a.time["released"].as_f64().unwrap_or_default())
                })
        });
        rows
    }

    fn free(&self) -> Vec<(String, String)> {
        self.offered()
            .into_iter()
            .filter(|model| model.free() && model.chats())
            .map(|model| (model.identity.id.clone(), model.name().to_owned()))
            .collect()
    }

    /// The model to start on from a plan or key of the person's own: OpenCode's own choice where
    /// that is one, never a model it gives away.
    fn own(&self) -> Option<ModelRef> {
        let signed_in = |provider: &str| self.account(provider).is_some_and(|account| !account.connections.is_empty());
        let own = |model: &&Listed| {
            let provider = model.identity.provider.as_str();
            model.chats() && !model.free() && (provider != "opencode" || signed_in(provider))
        };
        let chosen = self.fallback.iter().flatten().find_map(|model| self.runnable(model));
        let model = chosen.filter(own).or_else(|| self.offered().into_iter().find(own))?;
        Some(ModelRef { variant: None, ..model.identity.clone() })
    }

    fn runnable(&self, model: &ModelRef) -> Option<&Listed> {
        self.named(model).filter(|listed| {
            listed.enabled != Some(false) && !listed.retiring() && self.available(&model.provider, true)
        })
    }

    /// `wanted` where a conversation can start on it, or its provider's models are still loading.
    fn starts_on(&self, mut wanted: ModelRef) -> Option<ModelRef> {
        if let Some(listed) = self.runnable(&wanted) {
            wanted.id.clone_from(&listed.identity.id);
            return Some(wanted);
        }
        let known = self.providers.iter().any(|provider| provider.id == wanted.provider) || self.account(&wanted.provider).is_some();
        let still_loading = !self
            .models
            .iter()
            .any(|model| model.identity.provider == wanted.provider && model.enabled != Some(false));
        (known && still_loading && self.available(&wanted.provider, false)).then_some(wanted)
    }

    fn starting(&self, wanted: Option<ModelRef>, offered: &[&Listed]) -> Option<Option<ModelRef>> {
        if let Some(model) = wanted.and_then(|wanted| self.starts_on(wanted)) {
            return Some(Some(model));
        }
        let fallback = self.fallback.as_ref()?;
        if let Some(fallback) = fallback
            && self.runnable(fallback).is_some_and(|listed| !listed.free())
        {
            return Some(Some(fallback.clone()));
        }
        Some(
            offered
                .iter()
                .find(|model| !model.free() && !model.retiring() && model.hidden != Some(true))
                .map(|model| ModelRef {
                    variant: None,
                    ..model.identity.clone()
                }),
        )
    }

    fn named(&self, model: &ModelRef) -> Option<&Listed> {
        let of_provider = || {
            self.models
                .iter()
                .filter(|entry| entry.identity.provider == model.provider)
        };
        of_provider()
            .find(|entry| entry.identity.id == model.id)
            .or_else(|| of_provider().find(|entry| entry.aliases.contains(&model.id)))
    }

    fn readiness(&self, model: Option<ModelRef>, names: &Names) -> Option<Value> {
        let Some(model) = model else {
            return Some(json!({
                "model": null, "runs": false, "missing": "model", "choose": true,
                "refusal": "Choose a model to send it.",
                "action": action("choose", "Choose a Model", "Choose a model")
            }));
        };
        if agent_provider(&model.provider) {
            return None;
        }
        let named = self.named(&model);
        let listed = named.filter(|entry| entry.enabled != Some(false));
        let account = self.account(&model.provider);
        let ready = self.available(&model.provider, listed.is_some());
        if ready {
            if let Some(listed) = listed {
                let mut answer = json!({ "model": model, "name": listed.name(), "runs": true });
                // OpenCode exposes variants but does not name the default level.
                if model.variant.is_none() {
                    answer["effectiveEffort"] = json!("default");
                }
                return Some(answer);
            }
            if !self.models.iter().any(|entry| {
                entry.identity.provider == model.provider && entry.enabled != Some(false)
            }) {
                return None;
            }
            let name = named
                .map(Listed::name)
                .or_else(|| names.get(&model))
                .unwrap_or(&model.id);
            let refusal = account.map_or_else(
                || format!("{name} is no longer available: choose another model."),
                |account| {
                    format!(
                        "{name} is no longer among {}’s models: choose another model.",
                        account.name()
                    )
                },
            );
            let mut answer = json!({ "model": model, "runs": false, "missing": "gone", "choose": true,
                "refusal": refusal, "action": action("choose", "Choose a Model", "Choose another model") });
            if let Some(account) = account {
                answer["account"] = account.shown();
            }
            return Some(answer);
        }
        let account = account?;
        let name = listed
            .map(Listed::name)
            .or_else(|| names.get(&model))
            .unwrap_or(&model.id);
        let methods: Vec<_> = account.sign_in_methods().collect();
        let key = account.needs_key();
        let connects = !key
            && methods.iter().any(|method| method.kind == "external")
            && !methods.iter().any(|method| method.kind == "oauth");
        let provider = account.name();
        let mut answer = json!({ "model": model, "runs": false, "account": account.shown() });
        if let Some(listed) = listed {
            answer["name"] = json!(listed.name());
        }
        let (refusal, action) = if key {
            answer["missing"] = json!("key");
            let key = format!("{} {provider} key", article(provider));
            if let Some(plan) = Plan::of(&model.provider) {
                let with = format!("{} {} plan", article(plan.name), plan.name);
                answer["plan"] =
                    json!({ "name": plan.name, "agent": plan.agent, "provider": plan.provider });
                (
                    format!(
                        "{name} needs {key}: add one, or choose another model (with {with}, one under {}).",
                        plan.agent
                    ),
                    action(
                        "addKey",
                        "Add Key",
                        format!(
                            "Add {key} (with {with}, choose a model under {} instead)",
                            plan.agent
                        ),
                    ),
                )
            } else {
                (
                    format!("{name} needs {key}: add one, or choose another model."),
                    action("addKey", "Add Key", format!("Add {key}")),
                )
            }
        } else if connects {
            answer["missing"] = json!("signIn");
            answer["connects"] = json!(true);
            (
                format!("{name} needs {provider} connected: connect it, or choose another model."),
                action("signIn", "Connect", format!("Connect {provider}")),
            )
        } else {
            answer["missing"] = json!("signIn");
            (
                format!("{name} needs a sign-in to {provider}: sign in, or choose another model."),
                action("signIn", "Sign In", format!("Sign in to {provider}")),
            )
        };
        answer["refusal"] = json!(refusal);
        answer["action"] = action;
        Some(answer)
    }
}

fn entries<T: serde::de::DeserializeOwned>(values: Vec<Value>) -> Vec<T> {
    values
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect()
}

pub(crate) fn action(do_what: &str, label: &str, help: impl AsRef<str>) -> Value {
    json!({ "do": do_what, "label": label, "help": help.as_ref() })
}

/// (Grok's, retired, too: its conversations are the coding agents' to open, and none of its models
/// is offered.)
pub(crate) fn agent_provider(provider: &str) -> bool {
    matches!(
        provider.split('@').next(),
        Some("claude-code" | "codex-cli" | "cursor" | "grok-cli" | "antigravity")
    )
}

fn absolute_folder(text: &str) -> Option<PathBuf> {
    let path = Path::new(text);
    if !path.is_absolute() {
        return None;
    }
    let mut folder = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            folder.pop();
        } else {
            folder.push(component);
        }
    }
    Some(folder)
}

async fn known_folder(engine: &Engine, list: &LocalSessions, text: &str) -> Option<PathBuf> {
    let folder = absolute_folder(text)?;
    let matches = |text: &str| absolute_folder(text).as_ref() == Some(&folder);
    let projects = disk::read::<kuvo_store::projects::ProjectList>(&engine.home.join("box/projects.json"))
        .await
        .inspect_err(|error| eprintln!("{error}"))
        .ok()
        .flatten()
        .unwrap_or_default();
    let worktrees = crate::worktree_notes::kept(&engine.home)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let project = projects.projects.iter()
        .any(|project| {
            project["removed"] != true
                && project["directory"].is_string()
                && (project["directory"].as_str().is_some_and(matches)
                    || project["folders"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .any(matches))
        });
    let worktree = worktrees["worktrees"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|tree| {
            tree["project"].is_string()
                && tree["branch"].is_string()
                && [tree["root"].as_str(), tree["folder"].as_str()]
                    .into_iter()
                    .flatten()
                    .any(matches)
        });
    if (project || worktree || list.knows_folder(matches))
        && tokio::fs::metadata(&folder)
            .await
            .is_ok_and(|entry| entry.is_dir())
    {
        return Some(folder);
    }
    None
}

/// The folder of the coding agent's conversation the picker is for.
async fn picker_folder(engine: &Engine, id: &str) -> Result<String, Refusal> {
    let source = engine.agent_models.as_ref().ok_or_else(gone)?;
    match source.session_folder(id).await {
        Ok(Some(folder)) => Ok(folder),
        Ok(None) => Err(gone()),
        Err(_) => Err(Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "The coding agents on this computer aren't answering. Try again in a moment.",
        )),
    }
}

fn gone() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "This conversation is no longer available.",
    )
}

/// The models every client's picker offers here, the engine's and the coding agents', as their
/// rows (`providerID`, `id`, `name`, `side`, `aliases`, `efforts`, `retiring`, `hidden`); and
/// whether each place could say (`engine`, `agents`), where it runs.
pub struct OfferedModels {
    pub models: Vec<Value>,
    pub signed_out: BTreeSet<String>,
    pub engine: Option<bool>,
    pub agents: Option<bool>,
    pub agents_listing: bool,
}

pub struct SettingsModel {
    pub picker_provider: Option<Value>,
    pub provider: String,
    pub id: String,
    pub name: String,
}

/// A passive read can cross the server's idle deadline. Use its saved list if that
/// run ended, but do not disguise a failed read from a server that is still running.
/// `directory` is only opened for it where its list can differ (`place`).
async fn catalog_for(
    engine: &Engine,
    lease: Option<&Lease>,
    directory: &str,
    refresh: bool,
) -> Option<std::sync::Arc<Catalog>> {
    if let Some(lease) = lease {
        let directory = place::asked_in(engine, lease, directory).await;
        if let Some(catalog) = engine.catalogs.get(engine, lease, directory, refresh).await {
            return Some(catalog);
        }
        if engine.opencode(Demand::Passive).await
            .is_some_and(|now| now.run == lease.run)
        {
            return None;
        }
    }
    Catalog::kept(engine).await.map(std::sync::Arc::new)
}

/// What OpenCode lists: each model's provider, ID and name, and when it last said so (ms).
pub struct EngineModels {
    pub models: Vec<(String, String, String)>,
    pub listed_at: Option<u64>,
}

impl EngineModels {
    async fn of(engine: &Engine, catalog: &Catalog) -> Self {
        let home = engine.home.clone();
        Self {
            models: catalog
                .offered()
                .into_iter()
                .filter(|model| model.hidden != Some(true) && !model.retiring())
                .map(|model| (model.identity.provider.clone(), model.identity.id.clone(), model.name().to_owned()))
                .collect(),
            listed_at: tokio::task::spawn_blocking(move || kept::listed_at(&home)).await.ok().flatten(),
        }
    }
}

impl Engine {
    /// OpenCode's models as last kept, without asking or starting it. None: it never listed any.
    pub async fn kept_models(&self) -> Option<EngineModels> {
        let catalog = Catalog::kept(self).await?;
        Some(EngineModels::of(self, &catalog).await)
    }

    /// OpenCode's models asked anew, as a person asked to: it's started where it isn't running.
    /// None where it, or a provider it asks, couldn't be asked.
    pub async fn ask_models(&self) -> Option<EngineModels> {
        let lease = self.opencode(Demand::Start).await?;
        let catalog = self.catalogs.ask(self, &lease).await?;
        Some(EngineModels::of(self, &catalog).await)
    }

    /// OpenCode's own models a conversation can use for free, as it lists them now: each by its ID,
    /// with its name. It's started where it isn't running, and one at work in a project says what
    /// it last heard. None where it couldn't be asked.
    pub async fn ask_free_models(&self) -> Option<Vec<(String, String)>> {
        let lease = self.opencode(Demand::Start).await?;
        let catalog = self.catalogs.get(self, &lease, "", true).await?;
        Some(catalog.free())
    }

    /// A successful credentials change must be visible to the next picker, even before
    /// OpenCode's asynchronous events reach us. Keep the confirmed list for when it stops.
    pub async fn provider_credentials_changed(&self) {
        let engine = self.clone();
        // The credential has already changed. Complete the refresh even if the client leaves.
        let _ = tokio::spawn(async move {
            let lease = engine.opencode(Demand::Existing).await;
            engine.catalogs.refresh_after_mutation(&engine, lease.as_ref()).await;
        }).await;
    }

    /// Look at the model lists again before Settings reads them (`?refresh-models=1`), as the
    /// picker does when asked to: OpenCode's while it runs (never started for it), and with
    /// `agents` the coding agents' too. What's read anew is what the next read finds.
    pub async fn refresh_settings_models(&self, agents: bool) {
        let read_engine = async {
            if let Some(lease) = self.opencode(Demand::Passive).await {
                self.catalogs.get(self, &lease, "", true).await;
            }
        };
        let read_agents = async {
            if agents && let Some(source) = self.agent_models.as_ref() {
                let _ = source.catalog(true).await;
            }
        };
        tokio::join!(read_engine, read_agents);
    }

    /// Models for the shared subagent editor. The OpenCode catalog is passive;
    /// the coding agents supply their own account-bound models alongside it.
    pub async fn settings_models(&self) -> Option<Vec<SettingsModel>> {
        let engine = async {
            let lease = self.opencode(Demand::Passive).await;
            catalog_for(self, lease.as_ref(), "", false).await
        };
        let agents = async { self.agent_models.as_ref()?.catalog(false).await.ok() };
        let (engine, agents) = tokio::join!(engine, agents);
        if engine.is_none() && agents.is_none() { return None; }
        let mut models = Vec::new();
        if let Some(catalog) = engine {
            let mut seen = BTreeSet::new();
            for model in Listed::picker_order(&catalog.offered()) {
                let provider = &model.identity.provider;
                if !catalog.providers.iter().any(|ready| ready.id == *provider) {
                    continue;
                }
                models.push(SettingsModel {
                    picker_provider: seen.insert(provider).then(|| catalog.picker_provider(provider)),
                    provider: provider.clone(),
                    id: model.identity.id.clone(),
                    name: model.name().to_owned(),
                });
            }
        }
        if let Some(agents) = agents {
            models.extend(agents.models().filter_map(|model| {
                let provider = model["providerID"].as_str()?;
                if provider == "opencode-agent" || model["hidden"] == true || model["retiring"] == true { return None; }
                Some(SettingsModel {
                    picker_provider: None,
                    provider: provider.to_owned(),
                    id: model["id"].as_str()?.to_owned(),
                    name: model["name"].as_str()?.to_owned(),
                })
            }));
        }
        Some(models)
    }

    /// A confirmed sign-in from OpenCode's saved provider catalog. Never starts the
    /// engine or reads app integrations as though they were model providers.
    pub async fn checked_provider_sign_in(&self) -> Option<bool> {
        let home = self.home.clone();
        tokio::task::spawn_blocking(move || kept::checked_provider_sign_in(&home)).await.ok()?
    }

    /// What a lead may start sessions on here (list_models): the engine's only while it runs.
    pub async fn offered_models(&self) -> OfferedModels {
        let lease = self.opencode(Demand::Passive).await;
        let read_engine = catalog_for(self, lease.as_ref(), "", false);
        let read_agents = async { self.agent_models.as_ref()?.catalog(false).await.ok() };
        let (catalog, agents) = tokio::join!(read_engine, read_agents);
        // (OpenCode removed from this computer: none of its providers' models is offered.)
        let opencode_removed = agents.as_ref().is_some_and(crate::AgentCatalog::opencode_removed);
        let engine_models = catalog.as_deref().filter(|_| !opencode_removed).map(Catalog::offered).unwrap_or_default();
        let mut models: Vec<Value> = Listed::picker_order(&engine_models)
            .into_iter()
            .map(|model| model.picker_row())
            .collect();
        let mut signed_out = BTreeSet::new();
        if let Some(catalog) = &catalog {
            signed_out.extend(
                catalog
                    .accounts
                    .iter()
                    .filter(|account| {
                        !catalog.available(&account.id, false) && !account.needs_key()
                    })
                    .map(|account| account.id.clone()),
            );
        }
        if let Some(agents) = &agents {
            models.extend(agents.models());
            signed_out.extend(
                agents
                    .accounts
                    .iter()
                    .filter(|account| account.installed && !account.signed_in)
                    .map(|account| account.provider.clone()),
            );
        }
        OfferedModels {
            models,
            signed_out,
            engine: lease.is_some().then_some(catalog.is_some()),
            agents: self.agent_models.is_some().then_some(agents.is_some()),
            agents_listing: agents.as_ref().is_some_and(|catalog| !catalog.listing().is_empty()),
        }
    }
}

async fn picker(
    engine: &Engine,
    list: &LocalSessions,
    path: &str,
) -> Result<RouteReply<offered::Spec>, Refusal> {
    let home = engine.home.clone();
    let changed = tokio::task::spawn_blocking(move || kept::native_credentials_changed(&home))
        .await.unwrap_or(false);
    if changed { engine.catalogs.invalidate(false); }
    let demand = if changed { Demand::Start } else { Demand::Passive };
    let (answer, providers) = offer(engine, list, path, demand, false).await?;
    // Existing clients read the account detail carried beside a provider's base wire fields.
    RouteReply::json_with::<200>(sessions::typed(answer)?, [("providers", providers)]).map_err(
        |_| {
            Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The model picker could not be read.",
            )
        },
    )
}

impl Engine {
    /// What the model picker offers here (`kuvo/models/offered`), starting on `wanted` where it
    /// runs: the engine started for it (`start`), else its models only while it runs. None where
    /// neither it nor the coding agents can say.
    pub async fn offered_here(
        &self,
        list: &LocalSessions,
        wanted: Option<&Value>,
        start: bool,
    ) -> Option<Value> {
        let mut path = "kuvo/models/offered".to_owned();
        if let Some(wanted) = wanted
            && let (Some(provider), Some(id)) =
                (wanted["providerID"].as_str(), wanted["id"].as_str())
        {
            path = format!(
                "{path}?provider={}&model={}",
                crate::api::segment(provider),
                crate::api::segment(id)
            );
        }
        let demand = if start {
            Demand::Start
        } else {
            Demand::Passive
        };
        let (mut answer, providers) = offer(self, list, &path, demand, false).await.ok()?;
        answer["providers"] = providers;
        Some(answer)
    }

    /// What the model picker would offer here as far as it's known: neither OpenCode nor a coding
    /// agent is started for it. None where nothing can be said.
    pub async fn known_here(&self, list: &LocalSessions) -> Option<Value> {
        let (mut answer, providers) = offer(self, list, "kuvo/models/offered", Demand::Passive, true).await.ok()?;
        answer["providers"] = providers;
        Some(answer)
    }
}

/// The picker's answer, and its providers apart (as the route carries them). `known`: the coding
/// agents' models as far as they're known, none of them started to list them.
async fn offer(
    engine: &Engine,
    list: &LocalSessions,
    path: &str,
    demand: Demand,
    known: bool,
) -> Result<(Value, Value), Refusal> {
    let query = |key| {
        crate::query(path, key)
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    let refresh = query("refresh").as_deref() == Some("1");
    // (Asked to look again, it's read anew where OpenCode runs; else its kept list stands in. A
    // picker asks each time it opens: that never starts OpenCode.)
    let lease = engine.opencode(demand).await;
    if lease.is_none() && engine.agent_models.is_none() && !kept::known(&engine.home) {
        return Err(Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "OpenCode isn't running.",
        ));
    }
    // (A side chat about to start beside `side`: offered in its folder, starting on its model.)
    let side = query("side");
    let place = match query("session").or_else(|| side.clone()) {
        Some(id) => Some(picker_folder(engine, &id).await?),
        None => None,
    };
    let folder = match (place.as_ref(), query("folder")) {
        (None, Some(f)) => known_folder(engine, list, &f).await,
        _ => None,
    };
    let directory = match &place {
        Some(folder) => folder,
        None => folder.as_deref().and_then(Path::to_str).unwrap_or_default(),
    };
    let read_engine = catalog_for(engine, lease.as_ref(), directory, refresh);
    let read_agents = async {
        let source = engine.agent_models.as_ref()?;
        if known { source.known_catalog().await.ok() } else { source.catalog(refresh).await.ok() }
    };
    let (catalog, agents, starred, speeds) = tokio::join!(
        read_engine,
        read_agents,
        model_preferences::picked_stars(engine),
        model_preferences::picked_speeds(engine),
    );
    let starred = starred?;
    let speeds = speeds?;
    let engine_models = catalog.as_deref().map(Catalog::offered).unwrap_or_default();
    let mut models = Listed::picker_order(&engine_models)
        .into_iter()
        .map(|model| model.picker_row())
        .collect::<Vec<_>>();
    if let Some(agents) = &agents {
        models.extend(agents.models());
    }
    let mut seen = BTreeSet::new();
    let providers = models
        .iter()
        .filter_map(|model| {
            let provider = model["providerID"].as_str()?;
            if !seen.insert(provider) {
                return None;
            }
            let mut row = if model["side"] == "agents" {
                agents.as_ref()?.provider(provider)
            } else {
                catalog.as_ref()?.picker_provider(provider)
            };
            if let Some(speed) = speeds.get(provider).and_then(Value::as_str) {
                row["speed"] = json!(speed);
            }
            Some(row)
        })
        .collect::<Vec<_>>();
    let mut wanted = query("provider").filter(|provider| provider != "auto")
        .zip(query("model"))
        .map(|(provider, id)| ModelRef {
            provider,
            id,
            variant: query("variant"),
        });
    if wanted.is_none()
        && let Some(main) = &side
        && let Ok(Some((_, header))) = engine.agent_session(main).await
    {
        wanted = header.get("model").cloned().and_then(|model| serde_json::from_value::<ModelRef>(model).ok())
            .filter(|model| model.provider != "auto" && !model.id.is_empty());
    }
    // A new conversation with no model named starts on the model chosen for new sessions, else the
    // one used last here, else the agent chosen before there was that, then how hard it thinks.
    let chosen = wanted.is_none().then(|| kuvo_store::new_sessions::read(&engine.home));
    let configured = if wanted.is_none() {
        configured_default(engine).await
    } else {
        None
    };
    let preferred = [configured.clone(), chosen.as_ref().and_then(last_used)];
    let configured = configured.and_then(|model| usable_here(model, catalog.as_deref(), agents.as_ref()));
    let last = wanted.is_none() && configured.is_none();
    let last = chosen.as_ref().filter(|_| last).and_then(last_used).and_then(|model| usable_here(model, catalog.as_deref(), agents.as_ref()));
    // (The one used last thinks as it did.)
    let thinking = chosen.as_ref().filter(|_| last.is_none()).and_then(|chosen| chosen.thinking.as_deref());
    let wanted = wanted.or(configured).or(last).or_else(|| preferred_agent(agents.as_ref()?, chosen.as_ref()?));
    let starting = settle_starting(
        catalog.as_deref(),
        agents.as_ref(),
        wanted,
        thinking,
        lease.is_some(),
    );
    let defaults = query("for").as_deref() == Some("defaults");
    if defaults {
        models.retain(|model| model["retiring"] != true && model["hidden"] != true);
    }
    let mut answer = json!({
        "models": models, "starred": starred,
        "known": {"engine": catalog.is_some(), "agents": agents.is_some()},
    });
    if engine.agent_models.is_some() && agents.as_ref().is_none_or(|agents| !agents.unavailable.is_empty()) {
        answer["note"] = json!("Loading models…");
    }
    if let Some(agents) = &agents {
        answer["generations"] = json!(agents.generations);
        if !agents.unavailable.is_empty() {
            answer["unavailable"] = json!(
                agents
                    .unavailable
                    .iter()
                    .map(|id| {
                        let mut row = json!({"id": id});
                        if let Some(state) = agents.state_of(id) {
                            row["state"] = json!(state);
                        }
                        row
                    })
                    .collect::<Vec<_>>()
            );
        }
        let listing = agents.listing();
        if !listing.is_empty() {
            answer["listing"] = json!(listing);
        }
    }
    if let Some(starting) = starting {
        if starting.is_none() {
            answer["startChoice"] =
                json!({"label": "Choose a Model", "refusal": "Choose a model to send it."});
        }
        answer["starting"] = json!(starting);
    }
    if query("signIns").as_deref() == Some("1") {
        engine.offer_sign_ins(&mut answer, &preferred, query("signInsRevision").as_deref()).await;
    }
    if defaults || place.is_some() {
        answer["scoped"] = json!(true);
    }
    Ok((answer, json!(providers)))
}

fn article(word: &str) -> &'static str {
    let first = word.as_bytes().first().copied().unwrap_or_default();
    let vowel = if word.as_bytes().get(1).is_some_and(u8::is_ascii_uppercase)
        && first.is_ascii_uppercase()
    {
        b"AEFHILMNORSX".contains(&first)
    } else {
        b"aeiou".contains(&first.to_ascii_lowercase()) || word.starts_with("xA")
    };
    if vowel { "an" } else { "a" }
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Names {
    names: Vec<(String, String, String)>,
}

impl Names {
    pub(crate) async fn kept(home: &Path) -> Self {
        disk::read(&home.join("box/model-names.json")).await.ok().flatten().unwrap_or_default()
    }

    /// Use the picker's last known name without starting an agent to read a transcript.
    pub(crate) fn shown(&self, model: &ModelRef) -> String {
        self.get(model).map_or_else(|| crate::model_name::model_name(Some(&model.id)).1, str::to_owned)
    }

    fn get(&self, model: &ModelRef) -> Option<&str> {
        self.names
            .iter()
            .rev()
            .find(|(provider, id, _)| provider == &model.provider && id == &model.id)
            .map(|(_, _, name)| name.as_str())
    }

    /// `model` kept as named `name` (the newest 2000 kept). False where it was already.
    fn remember(&mut self, model: &ModelRef, name: &str) -> bool {
        if self.get(model) == Some(name) {
            return false;
        }
        self.names
            .retain(|(provider, id, _)| provider != &model.provider || id != &model.id);
        self.names
            .push((model.provider.clone(), model.id.clone(), name.to_owned()));
        if self.names.len() > 2000 {
            self.names.drain(..self.names.len() - 2000);
        }
        true
    }
}

/// The configured default model (`kuvo/config` `model`, `provider/id`), where set.
async fn configured_default(engine: &Engine) -> Option<ModelRef> {
    let settings = kuvo_store::settings::value_async(
        &engine.home,
        kuvo_os::mac_box::mac_home(&engine.home),
    )
    .await
    .ok()?;
    let (provider, id) = settings.get("model")?.as_str()?.split_once('/')?;
    if provider.is_empty() || id.is_empty() {
        return None;
    }
    Some(ModelRef { provider: provider.to_owned(), id: id.to_owned(), variant: None })
}

/// The default model as this computer can use it: it's one for all computers of the setup, and not each has
/// the same accounts, agents and providers. The same model on another account of its agent here will do;
/// none: this computer starts as if none were chosen, and never on an error.
fn usable_here(model: ModelRef, catalog: Option<&Catalog>, agents: Option<&crate::AgentCatalog>) -> Option<ModelRef> {
    if agent_provider(&model.provider) {
        // (Nothing known yet: it's asked for as it is.)
        let Some(agents) = agents else { return Some(model) };
        return agents.starting(model.clone()).or_else(|| agents.elsewhere(&model));
    }
    if agents.is_some_and(crate::AgentCatalog::opencode_removed) {
        return None;
    }
    match catalog {
        Some(catalog) => catalog.starts_on(model),
        // (OpenCode never listed any here.)
        None => agents.is_none().then_some(model),
    }
}

fn last_used(chosen: &kuvo_store::new_sessions::NewSessions) -> Option<ModelRef> {
    let last = chosen.last.clone()?;
    Some(ModelRef { provider: last.provider, id: last.id, variant: last.variant })
}

/// The person started a session here on `model`, or wrote to one on it: the next starts on it too,
/// where no model is chosen for new sessions.
pub(crate) async fn used(engine: &Engine, model: &Value) {
    let Ok(model) = serde_json::from_value::<ModelRef>(model.clone()) else { return };
    if model.provider == "auto" || model.provider.is_empty() || model.id.is_empty() {
        return;
    }
    let home = engine.home.clone();
    let used = kuvo_store::new_sessions::Used { provider: model.provider, id: model.id, variant: model.variant };
    match tokio::task::spawn_blocking(move || kuvo_store::new_sessions::used(&home, used)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => eprintln!("Kuvo couldn't keep which model was used last: {error}"),
        Err(error) => eprintln!("Kuvo couldn't keep which model was used last: {error}"),
    }
}

/// The same, of the session `id`: not a bot's, whose model is its own. Beside the message, which
/// never waits for it.
pub(crate) fn used_in(engine: &Engine, id: &str) {
    let (engine, id) = (engine.clone(), id.to_owned());
    tokio::spawn(async move {
        let read = tokio::time::timeout(std::time::Duration::from_secs(30), engine.agent_session(&id)).await;
        if let Ok(Ok(Some((_, header)))) = read {
            let session = Value::Object(header);
            if !kuvo_store::bot_note::is_bot(&session) {
                used(&engine, &session["model"]).await;
            }
        }
    });
}

/// A saved agent wins, where it runs here. Otherwise prefer a signed-in coding agent to a
/// provider default. The OpenCode adapter is ready just by being installed.
fn preferred_agent(agents: &crate::AgentCatalog, chosen: &kuvo_store::new_sessions::NewSessions) -> Option<ModelRef> {
    let signed_in = || agents.accounts.iter()
        .filter(|account| agent_provider(&account.provider) && account.signed_in_as.is_some())
        .find_map(|account| agents.first_of(&account.provider));
    match chosen.agent.as_deref() {
        Some(kuvo_store::new_sessions::OPENCODE) => None,
        Some(provider) => agents.first_of(provider).or_else(|| agents.first_of_kind(provider)).or_else(signed_in),
        None => signed_in(),
    }
}

/// The model a new conversation starts on, from either side's catalog, and how hard it thinks.
fn settle_starting(
    catalog: Option<&Catalog>,
    agents: Option<&crate::AgentCatalog>,
    wanted: Option<ModelRef>,
    thinking: Option<&str>,
    engine_running: bool,
) -> Option<Option<ModelRef>> {
    let engine_models = catalog.map(Catalog::offered).unwrap_or_default();
    let named = wanted.is_some();
    let (wanted, agent_choice) = match wanted {
        Some(model) if agent_provider(&model.provider) => {
            let choice = match agents {
                Some(agents) => agents.starting(model),
                None => Some(model),
            };
            (None, choice)
        }
        other => (other, None),
    };
    let mut starting = agent_choice.map(Some).or_else(|| {
        catalog
            .and_then(|catalog| {
                catalog
                    .starting(wanted, &engine_models)
                    .map(|model| model.or_else(|| agents.and_then(crate::AgentCatalog::first)))
            })
    });
    if starting.is_none() && !engine_running && !named && catalog.is_none() && agents.is_some() {
        starting = Some(agents.and_then(crate::AgentCatalog::first));
    }
    if let (Some(Some(model)), Some(level)) = (starting.as_mut(), thinking)
        && model.variant.is_none()
    {
        let efforts: Vec<String> = if agent_provider(&model.provider) {
            agents.map(|agents| agents.efforts_of(model).to_vec()).unwrap_or_default()
        } else {
            catalog
                .and_then(|catalog| {
                    let offered = catalog.offered();
                    let listed = offered.into_iter().find(|row| {
                        row.identity.provider == model.provider
                            && (row.identity.id == model.id || row.aliases.contains(&model.id))
                    })?;
                    Some(
                        listed
                            .variants
                            .iter()
                            .filter_map(|variant| variant["id"].as_str())
                            .map(str::to_owned)
                            .collect(),
                    )
                })
                .unwrap_or_default()
        };
        model.variant = kuvo_store::new_sessions::thinking_for(level, &efforts);
    }
    starting
}

/// The model a new conversation in `directory` starts on here, with none named (`starting_model`).
pub(crate) async fn starting_here(
    engine: &Engine,
    lease: Option<&Lease>,
    directory: &str,
) -> Option<Option<Value>> {
    starting_here_with(engine, lease, directory, StartFor::Conversation).await
}

/// The starting model from what the box already knows, without asking a coding agent to list its
/// models (the welcome bot made as the box starts must not start one for that).
pub(crate) async fn starting_here_without_asking(
    engine: &Engine,
    lease: Option<&Lease>,
    directory: &str,
) -> Option<Option<Value>> {
    starting_here_with(engine, lease, directory, StartFor::Startup).await
}

pub(crate) enum StartFor {
    Conversation,
    Startup,
    Welcome,
}

pub(crate) async fn starting_here_with(
    engine: &Engine,
    lease: Option<&Lease>,
    directory: &str,
    purpose: StartFor,
) -> Option<Option<Value>> {
    let chosen = kuvo_store::new_sessions::read(&engine.home);
    let read_engine = catalog_for(engine, lease, directory, false);
    let read_agents = async {
        if matches!(purpose, StartFor::Startup) {
            return None;
        }
        engine.agent_models.as_ref()?.catalog(false).await.ok()
    };
    let (catalog, agents, configured) = tokio::join!(read_engine, read_agents, configured_default(engine));
    let configured = configured.and_then(|model| usable_here(model, catalog.as_deref(), agents.as_ref()));
    // (Not for the welcome bot: made as the box starts, before the person used any.)
    let last = last_used(&chosen)
        .filter(|_| configured.is_none() && matches!(purpose, StartFor::Conversation))
        .and_then(|model| usable_here(model, catalog.as_deref(), agents.as_ref()));
    // (It thinks as it did.)
    let thinking = chosen.thinking.as_deref().filter(|_| last.is_none());
    let mut wanted = configured.or(last).or_else(|| preferred_agent(agents.as_ref()?, &chosen));
    // Chief can exist before sign-in. A transient engine default must not
    // become a permanent bot preference while accounts are still arriving:
    // only a plan or key of the person's own does, once every agent has said its models.
    if !matches!(purpose, StartFor::Conversation)
        && wanted.is_none() && chosen.agent.as_deref() != Some(kuvo_store::new_sessions::OPENCODE)
    {
        let own = agents.as_ref().filter(|agents| agents.listing().is_empty() && !agents.opencode_removed()).and(catalog.as_deref()).and_then(Catalog::own);
        wanted = Some(own?);
    }
    let starting = settle_starting(
        catalog.as_deref(),
        agents.as_ref(),
        wanted,
        thinking,
        lease.is_some(),
    )?;
    match starting {
        Some(model) => Some(Some(serde_json::to_value(model).ok()?)),
        None => Some(None),
    }
}

pub(crate) async fn readiness(engine: &Engine, lease: Option<&Lease>, session: &Session) -> Option<Value> {
    let catalog = catalog_for(engine, lease, session.directory(), false).await?;
    let selected = session
        .header
        .get("model")
        .and_then(|model| serde_json::from_value::<ModelRef>(model.clone()).ok());
    // OpenCode's own default (also used by migrated model-list conversations) is
    // an implicit selection, not a model id in the provider catalog.
    let model = selected
        .filter(|model| model.provider != "opencode-agent" || model.id != "default")
        .map(Some)
        .or(catalog.fallback.clone())?;
    // One of OpenCode's providers' models, OpenCode removed here: added back first.
    if let Some(chosen) = model.as_ref().filter(|chosen| !agent_provider(&chosen.provider))
        && let Some(agents) = engine.agent_models.as_ref()
        && let Ok(agents) = agents.catalog(false).await
        && agents.opencode_removed()
    {
        return named(engine, Some(chosen), |names| agents.opencode_readiness(chosen, names.get(chosen))).await;
    }
    named(engine, model.as_ref(), |names| catalog.readiness(model.clone(), names)).await
}

/// What `answer` says of the model a conversation is on, told the names models were last listed
/// by; its name kept while it runs, so it's named as it was once it doesn't (the box restarted
/// since too).
async fn named(
    engine: &Engine,
    model: Option<&ModelRef>,
    answer: impl FnOnce(&Names) -> Option<Value>,
) -> Option<Value> {
    let path = engine.home.join("box/model-names.json");
    let _turn = engine.turn("model-names").await;
    let mut names = Names::kept(&engine.home).await;
    let answer = answer(&names)?;
    if let Some(model) = model
        && answer["runs"] == true
        && let Some(name) = answer["name"].as_str()
        && names.remember(model, name)
    {
        let _ = disk::durable(path, names).await;
    }
    Some(answer)
}

/// A coding agent's own subagent runs on what its agent gives it, with no model to choose: the one
/// its agent confirmed it ran on, then the one its parent asked for, then the conversation's own.
async fn subagent_model(
    engine: &Engine,
    header: &serde_json::Map<String, Value>,
    own: Option<ModelRef>,
) -> Option<Value> {
    let said = |key: &str| {
        header
            .get("metadata")
            .and_then(|metadata| metadata.get("kuvo"))
            .and_then(|kuvo| kuvo.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    };
    let provider = own.as_ref().map(|own| own.provider.clone()).unwrap_or_default();
    let fixed = |id: String, name: String, observed: bool| {
        let model = json!({ "providerID": provider, "id": id });
        let mark = if observed {
            crate::session_provider::resolve_session_provider(None, Some(&id), None)
                .or_else(|| crate::session_provider::model_provider(&model))
        } else {
            crate::session_provider::model_provider(&model)
        };
        let mut row = json!({ "model": model, "name": name, "runs": true, "fixed": true });
        if let Some(mark) = mark { row["provider"] = json!(mark); }
        row
    };
    let named = |id: &str| crate::model_name::model_name(Some(id)).1;
    if let Some(ran) = said("ranOn") {
        let name = named(&ran);
        return Some(fixed(ran, name, true));
    }
    if let Some(requested) = said("requestedModel") {
        let name = format!("{} (requested)", named(&requested));
        return Some(fixed(requested, name, true));
    }
    let own = own?;
    // (Named as its agent lists it, else as it was last named here, else from its id.)
    let listed = match (agent_provider(&own.provider), &engine.agent_models) {
        (true, Some(source)) => source.catalog(false).await.ok().and_then(|catalog| {
            catalog.readiness(&own, None)?["name"].as_str().map(str::to_owned)
        }),
        _ => None,
    };
    let name = match listed {
        Some(name) => name,
        None => Names::kept(&engine.home).await.shown(&own),
    };
    Some(fixed(own.id, name, false))
}

/// What a coding agent's conversation's model is and needs: on one of the agents' own models, as
/// they list it; on one of OpenCode's, as OpenCode lists it (live where it runs, else its kept
/// list). `Some(None)` where that can't be said now; `None` where it isn't a coding agent's
/// conversation.
pub(crate) async fn agent_readiness(engine: &Engine, id: &str) -> Option<Option<Value>> {
    let (_, header) = engine.agent_session(id).await.ok()??;
    let model = header
        .get("model")
        .and_then(|model| serde_json::from_value::<ModelRef>(model.clone()).ok());
    if header.get("parentID").and_then(Value::as_str).is_some_and(|parent| !parent.is_empty()) {
        return Some(subagent_model(engine, &header, model).await);
    }
    let Some(model) = model else {
        return Some(None);
    };
    if agent_provider(&model.provider) {
        let Some(source) = &engine.agent_models else {
            return Some(None);
        };
        let Ok(catalog) = source.catalog(false).await else {
            return Some(None);
        };
        if matches!(source.sign_in(&model.provider, false).await, Ok(Some(signed::Reading::Checking(_) | signed::Reading::NoSlot))) {
            return Some(None);
        }
        let known = |names: &Names| catalog.readiness(&model, names.get(&model));
        let mut answer = named(engine, Some(&model), known).await;
        if model.variant.is_none()
            && let Some(answer) = answer.as_mut().filter(|answer| answer["runs"] == true)
            && let Ok(Some(effort)) = source.session_effort(id, &model.provider, &model.id).await
        {
            answer["effectiveEffort"] = json!(effort);
        }
        return Some(answer);
    }
    let session: Session = serde_json::from_value(Value::Object(header)).ok()?;
    let lease = engine.opencode(Demand::Passive).await;
    let answer = readiness(engine, lease.as_ref(), &session).await;
    if answer.is_none() && lease.is_none()
        && let Some(need) = engine.model_needs(&json!(model)).await
    {
        let name = need["account"]["name"].as_str()?;
        return Some(Some(json!({
            "model":model, "runs":false, "missing":need["first"], "account":need["account"],
            "refusal":format!("{} needs a sign-in to {name}: sign in, or choose another model.", model.id),
            "action":action("signIn", "Sign In", format!("Sign in to {name}")), "needs":need,
        })));
    }
    Some(answer)
}

pub(crate) fn register(engine: &Engine, list: LocalSessions, routes: &mut Registry) {
    let here = engine.clone();
    routes.register::<offered::Spec, _, _>(Access::Any, move |call| {
        let here = here.clone();
        let list = list.clone();
        async move { picker(&here, &list, &call.request.path).await }
    });
    let engine = engine.clone();
    routes.register::<route::Spec, _, _>(Access::Any, move |call| {
        let engine = engine.clone();
        async move {
            let ids: BTreeSet<_> = crate::query(&call.request.path, "sessions")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|id| sessions::valid_id(id))
                .map(str::to_owned)
                .collect();
            if ids.is_empty() || ids.len() > 200 {
                return Err(Refusal::new(
                    StatusCode::BAD_REQUEST,
                    "Name the sessions: sessions=<id>,<id>… (200 at most).",
                ));
            }
            let rows = futures_util::future::join_all(ids.into_iter().map(|id| {
                let engine = &engine;
                async move {
                    let mut answer = agent_readiness(engine, &id).await.flatten()?;
                    if let Some(need) = engine.sign_in_words(&id, &answer["model"]).await {
                        if answer["runs"] == true {
                            let name = need["account"]["name"].as_str().unwrap_or_default();
                            answer["runs"] = false.into();
                            answer["missing"] = need["first"].clone();
                            answer["refusal"] = format!("Sign in to {name} again to go on.").into();
                            answer["action"] = action("signIn", "Sign In Again", format!("Sign in to {name}"));
                            answer["account"] = need["account"].clone();
                        }
                        answer["needs"] = need;
                        if answer["name"].is_null()
                            && let Ok(model) = serde_json::from_value::<ModelRef>(answer["model"].clone())
                            && let Some(name) = Names::kept(&engine.home).await.get(&model).map(str::to_owned).or_else(|| engine.name_elsewhere(&model))
                        {
                            answer["name"] = name.into();
                        }
                    }
                    let provider = crate::session_provider::resolve_session_provider(
                        answer["model"]["providerID"].as_str().or(answer["plan"]["provider"].as_str()).or(answer["account"]["id"].as_str()),
                        answer["model"]["id"].as_str(),
                        answer["account"]["name"].as_str(),
                    );
                    if answer["provider"].is_null()
                        && let Some(provider) = provider
                    {
                        answer["provider"] = json!(provider);
                    }
                    Some((id, answer))
                }
            }))
            .await;
            let sessions: serde_json::Map<_, _> = rows.into_iter().flatten().collect();
            Ok(RouteReply::json::<200>(sessions::typed(
                json!({ "sessions": sessions }),
            )?))
        }
    });
}
