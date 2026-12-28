//! The picker contract supplied by the coding-agent and usage runtimes.

use std::{collections::BTreeMap, future::Future, io, pin::Pin};

use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{ModelRef, ModelSpeed, order};

pub type CatalogRead<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

pub trait AgentModelSource: Send + Sync {
    /// The account behind one model. Does not enumerate or start other agents.
    fn sign_in<'a>(&'a self, _provider: &'a str, _refresh: bool) -> CatalogRead<'a, Option<crate::signed::Reading>> {
        Box::pin(async { Ok(None) })
    }
    /// A prompt needs this agent. Did a program that failed its earlier check recover?
    fn recheck_program<'a>(&'a self, _provider: &'a str) -> CatalogRead<'a, bool> {
        Box::pin(async { Ok(false) })
    }
    /// Identify a refused sign-in even after the agent has marked it expired.
    fn login_mark<'a>(&'a self, _provider: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn login_identity<'a>(&'a self, _provider: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn catalog(&self, refresh: bool) -> CatalogRead<'_, AgentCatalog>;
    /// `catalog` as far as it's known: no agent is started for it.
    fn known_catalog(&self) -> CatalogRead<'_, AgentCatalog> { self.catalog(false) }
    /// A current plan reading that proves room, or names an exhausted window's reset.
    fn plan_limit_reset(&self, _provider: &str, _model: &str, _stopped_at: u64, _model_scoped: bool) -> Option<u64> { None }
    /// A configured threshold crossed by an accepted reading, for the given conversation and
    /// its same-plan lead (if any).
    fn plan_identity(&self, _provider: &str) -> Option<String> { None }
    fn has_plan_caps(&self) -> bool { false }
    fn plan_caps_enabled(&self, _provider: &str, _conversations: &[String]) -> bool { self.has_plan_caps() }
    fn plan_cap(&self, _provider: &str, _model: &str, _conversations: &[String]) -> Option<PlanCap> { None }
    /// The plan's 5-hour and weekly limits as the given conversation's caps meet them, read as
    /// `plan_cap` reads them; none where the account isn't read here.
    fn plan_meters(&self, _provider: &str, _model: &str, _conversations: &[String]) -> Option<Vec<PlanMeter>> { None }
    /// Positive evidence that an already held cap is over, where a reset wasn't named.
    /// Absence of usage data is not evidence of room.
    fn plan_cap_cleared(&self, _provider: &str, _model: &str, _conversations: &[String], _held: &PlanCap) -> bool { false }
    fn plan_limit_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> { None }
    /// A conversation on `provider` stopped at its limit with no reset said: read its account now
    /// where that's only possible while its agent runs (`plan_limit_changes` tells the reading).
    fn plan_limit_read(&self, _provider: &str) {}
    /// What Usage calls the account `provider` runs on, and whether a try on it may cost money;
    /// none where Usage doesn't read it.
    fn plan_account(&self, _provider: &str) -> Option<PlanAccount> { None }
    /// The early version `provider`'s agent is on here, where there's a normal one to go back to.
    fn early_version(&self, _provider: &str) -> Option<EarlyVersion> { None }
    /// The agent's own resolved level for this saved conversation, where it reported one.
    fn session_effort<'a>(&'a self, _session: &'a str, _provider: &'a str, _model: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn session_folder<'a>(&'a self, session: &'a str) -> CatalogRead<'a, Option<String>>;
}

/// An agent's program on an early version, and the normal one to go back to (none: it didn't say
/// its version).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarlyVersion {
    pub installed: String,
    pub normal: Option<String>,
}

/// An account as Usage reads it: its name there, and whether a try may cost money (a balance to
/// spend, or extra usage past the plan).
pub struct PlanAccount {
    pub title: String,
    pub pays: bool,
}

/// A user-set threshold, not a provider refusal.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCap {
    pub account: String,
    pub window: String,
    pub percent: u8,
    pub resets_at: Option<u64>,
    /// The accepted meter behind the words, used to check clearance without guessing.
    #[serde(default)]
    pub window_key: String,
    #[serde(default)]
    pub account_key: String,
    #[serde(default)]
    pub minutes: u32,
    #[serde(default)]
    pub read_at: u64,
    /// The setting it comes from: `own` (the session's), `bot` (its bot's), `default`
    /// (Settings'), `account` (the account's ceiling) or `lead` (the conversation that started
    /// it, on the same plan). None from a box before it was said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The bot or session whose cap it is (its own, its bot's or a lead's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub whose: Option<String>,
    /// That bot's name, as the box that holds the turn knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One of a plan's windows (5 hours or the week) as a conversation's caps meet it.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanMeter {
    /// The account, as Usage names it.
    pub account: String,
    pub minutes: u32,
    pub reading: PlanReading,
    /// The cap its next turn is held at, with every ceiling counted; none where it's off.
    pub cap: Option<CapInForce>,
}

/// How much of a window is used, by its accepted reading.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlanReading {
    /// This share (0 to 1). Of several that count (a model's own week beside the plan's), the
    /// fullest: the one that would hold a turn first.
    Used(f64),
    /// Its reset passed and nothing was read since.
    Resetting,
    /// No reading is current: none yet, one too old, or a plan without this window.
    Unread,
}

/// A cap in force: its share, the setting it comes from and whose it is, as in `PlanCap`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapInForce {
    pub percent: u8,
    pub from: &'static str,
    pub whose: Option<String>,
    pub name: Option<String>,
}

pub struct AgentCatalog {
    pub accounts: Vec<ModelAccount>,
    pub models: Vec<AgentModel>,
    pub unavailable: Vec<String>,
    pub generations: BTreeMap<String, String>,
}

pub struct ModelAccount {
    pub provider: String,
    pub kind: String,
    pub id: String,
    pub name: String,
    pub short_name: String,
    pub label: Option<String>,
    pub signed_in_as: Option<String>,
    pub plan: Option<String>,
    pub installed: bool,
    pub signed_in: bool,
    pub complete: bool,
    /// Its agent was removed from this computer: none of its models runs until it's added back.
    pub removed: bool,
    /// Why only its agent's usual aliases are listed (a state code), while no real list is known.
    pub state: Option<String>,
}

impl ModelAccount {
    fn runs(&self) -> bool {
        self.installed && self.signed_in && !self.removed
    }

    /// The installed agent's name, not its default account's plan or login.
    fn agent_name(&self, _catalog: &AgentCatalog) -> &str {
        self.name.split(" · ").next().unwrap_or(&self.name)
    }
}

/// The model id of a coding agent's conversation where none is chosen for it, and its agent picks
/// its own: what one starts on before its agent has listed its models on that computer.
const AGENT_PICKS: &str = "default";

pub struct AgentModel {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    pub speeds: Vec<ModelSpeed>,
    pub hidden: bool,
    pub retiring: bool,
    pub provisional: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OfferedAccount<'a> {
    agent: &'a str,
    id: &'a str,
    agent_name: &'a str,
    name: &'a str,
    short_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<&'a str>,
}

impl AgentCatalog {
    fn account(&self, provider: &str) -> Option<&ModelAccount> {
        self.accounts
            .iter()
            .find(|account| account.provider == provider)
    }

    fn runs(&self, provider: &str) -> bool {
        self.account(provider).is_some_and(ModelAccount::runs)
    }

    fn complete(&self, account: &ModelAccount) -> bool {
        account.complete
            && self
                .models
                .iter()
                .any(|model| model.provider == account.provider && !model.provisional)
    }

    pub(crate) fn listing(&self) -> Vec<&str> {
        self.accounts
            .iter()
            .filter(|account| account.runs() && !self.complete(account))
            .map(|account| account.provider.as_str())
            .collect()
    }

    /// Why `provider` still lists only its usual aliases, as a state code for clients.
    pub(crate) fn state_of(&self, provider: &str) -> Option<&str> {
        self.account(provider)?.state.as_deref()
    }

    pub(crate) fn starting(&self, mut wanted: ModelRef) -> Option<ModelRef> {
        let account = self
            .account(&wanted.provider)
            .filter(|account| account.runs())?;
        if wanted.id == AGENT_PICKS {
            return Some(wanted);
        }
        let models = || {
            self.models
                .iter()
                .filter(|model| model.provider == wanted.provider)
        };
        if let Some(model) = models()
            .find(|model| model.id == wanted.id)
            .or_else(|| models().find(|model| model.aliases.contains(&wanted.id)))
        {
            if model.retiring {
                return None;
            }
            wanted.id.clone_from(&model.id);
            return Some(wanted);
        }
        (!self.complete(account) || self.unavailable.contains(&wanted.provider)).then_some(wanted)
    }

    /// What a conversation on `model`, one of the coding agents' own, can
    /// do now, as `kuvo/sessions/models` says it: its name and whether it runs, and where it can't,
    /// why and what fixes it (`refusal`, `action`, in the engine's catalog's words). None where it
    /// isn't one of theirs, or can't be said yet (its agent's models still being listed). `known`:
    /// the name it was last listed by, for one no longer listed.
    pub(crate) fn readiness(&self, model: &ModelRef, known: Option<&str>) -> Option<Value> {
        let listed = self
            .models
            .iter()
            .filter(|entry| entry.provider == model.provider)
            .find(|entry| entry.id == model.id || entry.aliases.contains(&model.id));
        let name = listed.map(|entry| entry.name.as_str());
        let default_effort = listed.and_then(|entry| entry.default_effort.as_deref());
        let (name, missing) = match self.account(&model.provider) {
            // An account you removed: its models went with it.
            None => (name, Some(Missing::Gone(None))),
            Some(account) if account.removed => (name, Some(Missing::Removed(account))),
            Some(account) if !account.installed => (name, Some(Missing::Install(account))),
            Some(account) if !account.signed_in => (name, Some(Missing::SignIn(account))),
            // (Or on the model its agent picks itself, as one started before its agent had listed
            // its models here: never gone once they're listed.)
            Some(_) if listed.is_some() || model.id == AGENT_PICKS => (name, None),
            // Signed in with none listed, or only its agent's usual ones, or from an agent
            // that can't say its list is all it runs: one missing may still run.
            Some(account) if self.unavailable.contains(&model.provider) || !self.complete(account) => return None,
            Some(account) => (name, Some(Missing::Gone(Some(account)))),
        };
        let mut answer = json!({ "model": model });
        if let Some(name) = name {
            answer["name"] = json!(name);
        }
        let Some(missing) = missing else {
            answer["runs"] = json!(true);
            if model.variant.is_none() {
                answer["effectiveEffort"] = json!(default_effort.filter(|effort| !effort.trim().is_empty()).unwrap_or("default"));
            }
            return Some(answer);
        };
        answer["runs"] = json!(false);
        let named = name.or(known).unwrap_or(&model.id);
        let account = missing.account();
        if let Some(account) = account {
            answer["account"] = json!({ "id": account.provider, "name": account.name, "shortName": account.short_name });
            if let Some(label) = &account.label {
                answer["account"]["label"] = json!(label);
            }
        }
        let (kind, refusal, action) = match missing {
            Missing::SignIn(account) => (
                "signIn",
                format!("{named} needs a sign-in to {}: sign in, or choose another model.", account.name),
                crate::models::action("signIn", "Sign In", format!("Sign in to {}", account.name)),
            ),
            Missing::Install(account) => (
                "install",
                format!("{named} needs {} installed: install it, or choose another model.", account.name),
                crate::models::action("install", "Install", format!("Install {}", account.name)),
            ),
            // Its agent removed here: added back from Accounts, its conversations go on.
            Missing::Removed(account) => (
                "removed",
                format!("{} was removed from this computer: add it back to use {named}, or choose another model.", account.agent_name(self)),
                crate::models::action("add", "Add Back", format!("Add {} back", account.agent_name(self))),
            ),
            Missing::Gone(account) => {
                answer["choose"] = json!(true);
                let refusal = match account {
                    Some(account) => format!("{named} is no longer among {}’s models: choose another model.", account.name),
                    None => format!("{named} is no longer available: choose another model."),
                };
                ("gone", refusal, crate::models::action("choose", "Choose a Model", "Choose another model"))
            }
        };
        answer["missing"] = json!(kind);
        answer["refusal"] = json!(refusal);
        answer["action"] = action;
        Some(answer)
    }

    /// Whether OpenCode, whose providers' models are the engine's, was removed from this computer:
    /// none of them is offered or runs until it's added back.
    pub(crate) fn opencode_removed(&self) -> bool {
        self.accounts.iter().any(|account| account.kind == "opencode" && account.removed)
    }

    /// A conversation on one of OpenCode's providers' models, OpenCode removed here: as one of a
    /// removed agent's own models says it.
    pub(crate) fn opencode_readiness(&self, model: &ModelRef, known: Option<&str>) -> Option<Value> {
        let account = self.accounts.iter().find(|account| account.kind == "opencode" && account.removed)?;
        let named = known.unwrap_or(&model.id);
        Some(json!({
            "model": model, "runs": false, "missing": "removed",
            "account": { "id": account.provider, "name": account.name, "shortName": account.short_name },
            "refusal": format!("{} was removed from this computer: add it back to use {named}, or choose another model.", account.name),
            "action": crate::models::action("add", "Add Back", format!("Add {} back", account.name)),
        }))
    }

    /// The accounts of `provider`'s agent, but for that one.
    fn others_of_its_agent<'a>(&'a self, provider: &'a str) -> impl Iterator<Item = &'a ModelAccount> {
        let agent = |provider: &str| provider.split('@').next().map(str::to_owned);
        self.accounts.iter().filter(move |account| account.provider != provider && agent(&account.provider) == agent(provider))
    }

    /// `model` on another account of its agent, where that runs it here.
    pub(crate) fn elsewhere(&self, model: &ModelRef) -> Option<ModelRef> {
        self.others_of_its_agent(&model.provider)
            .find_map(|account| self.starting(ModelRef { provider: account.provider.clone(), ..model.clone() }))
    }

    /// The first model another account of `provider`'s agent runs here now.
    pub(crate) fn first_of_kind(&self, provider: &str) -> Option<ModelRef> {
        self.others_of_its_agent(provider).find_map(|account| self.first_of(&account.provider))
    }

    /// The first model `provider` runs here now (none: it doesn't run here).
    pub(crate) fn first_of(&self, provider: &str) -> Option<ModelRef> {
        self.models
            .iter()
            .find(|model| model.provider == provider && !model.retiring && !model.hidden && self.runs(&model.provider))
            .map(|model| ModelRef { provider: model.provider.clone(), id: model.id.clone(), variant: None })
    }

    /// The thinking levels `model` offers, least first.
    pub(crate) fn efforts_of(&self, model: &ModelRef) -> &[String] {
        self.models
            .iter()
            .find(|entry| entry.provider == model.provider && (entry.id == model.id || entry.aliases.contains(&model.id)))
            .map_or(&[], |entry| entry.efforts.as_slice())
    }

    pub(crate) fn first(&self) -> Option<ModelRef> {
        self.models
            .iter()
            .find(|model| !model.retiring && !model.hidden && self.runs(&model.provider))
            .map(|model| ModelRef {
                provider: model.provider.clone(),
                id: model.id.clone(),
                variant: None,
            })
    }

    pub(crate) fn models(&self) -> impl Iterator<Item = Value> + '_ {
        let running = self.models.iter().filter(|model| self.runs(&model.provider));
        order::ordered(running, |model| order::Model {
            provider: &model.provider,
            id: &model.id,
            name: &model.name,
            released: None,
            family: None,
            kind: None,
        })
            .into_iter()
            .map(|model| {
                let mut shown = json!({
                    "providerID": model.provider, "id": model.id, "name": model.name,
                    "aliases": model.aliases, "efforts": model.efforts, "side": "agents",
                });
                if model.retiring {
                    shown["retiring"] = json!(true);
                }
                if model.hidden {
                    shown["hidden"] = json!(true);
                }
                if !model.speeds.is_empty() {
                    shown["speeds"] = json!(model.speeds);
                }
                shown
            })
    }

    pub(crate) fn provider(&self, id: &str) -> Value {
        let Some(account) = self.account(id) else {
            return json!({"id": id, "name": id});
        };
        let agent_name = account.agent_name(self);
        let name = account.name.as_str();
        let mut provider = json!({
            "id": id, "name": account.name,
            "account": OfferedAccount { agent: &account.kind, id: &account.id, agent_name, name, short_name: &account.short_name, plan: account.plan.as_deref() },
        });
        if let Some(label) = &account.label {
            provider["label"] = json!(label);
        }
        provider
    }
}

/// What a coding agent's own model lacks to run here.
enum Missing<'a> {
    SignIn(&'a ModelAccount),
    Install(&'a ModelAccount),
    /// Its agent was removed from this computer.
    Removed(&'a ModelAccount),
    /// No longer among its account's models (none: the account itself is gone).
    Gone(Option<&'a ModelAccount>),
}

impl<'a> Missing<'a> {
    fn account(&self) -> Option<&'a ModelAccount> {
        match *self {
            Missing::SignIn(account) | Missing::Install(account) | Missing::Removed(account) => Some(account),
            Missing::Gone(account) => account,
        }
    }
}

impl crate::Engine {
    pub fn with_agent_model_source(mut self, source: std::sync::Arc<dyn AgentModelSource>) -> Self {
        self.agent_models = Some(source);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A conversation on an agent removed from its computer (#993): none of its models runs or is
    /// offered, and its own model says so, offering to add it back.
    #[test]
    fn a_removed_agents_model_offers_adding_it_back() {
        let account = |removed: bool| ModelAccount {
            provider: "antigravity".into(), kind: "antigravity".into(), id: "default".into(), name: "Antigravity".into(), short_name: "Antigravity".into(),
            label: None, signed_in_as: None, plan: None, installed: true, signed_in: !removed, complete: true, removed, state: None,
        };
        let model = || AgentModel {
            provider: "antigravity".into(), id: "gemini-5".into(), name: "Gemini 5".into(), aliases: vec![], efforts: vec![],
            default_effort: None, speeds: vec![], hidden: false, retiring: false, provisional: false,
        };
        let catalog = |removed: bool| AgentCatalog { accounts: vec![account(removed)], models: vec![model()], unavailable: vec![], generations: BTreeMap::new() };
        let wanted = ModelRef { provider: "antigravity".into(), id: "gemini-5".into(), variant: None };
        assert_eq!(catalog(false).models().count(), 1);
        assert_eq!(catalog(false).readiness(&wanted, None).unwrap()["runs"], true);

        let removed = catalog(true);
        assert_eq!(removed.models().count(), 0);
        assert!(removed.first().is_none() && removed.starting(wanted.clone()).is_none());
        let said = removed.readiness(&wanted, None).unwrap();
        assert_eq!(said["runs"], false);
        assert_eq!(said["missing"], "removed");
        assert_eq!(said["account"], json!({ "id": "antigravity", "name": "Antigravity", "shortName": "Antigravity" }));
        assert_eq!(said["refusal"], "Antigravity was removed from this computer: add it back to use Gemini 5, or choose another model.");
        assert_eq!(said["action"], json!({ "do": "add", "label": "Add Back", "help": "Add Antigravity back" }));
    }

    /// A conversation started on the model its agent picks itself, before the agent had listed its
    /// models on that computer (one just woken for it), still runs once they're listed, its next
    /// message taken rather than refused as on a model that's gone.
    #[test]
    fn the_model_an_agent_picks_itself_runs_once_its_models_are_listed() {
        let account = ModelAccount {
            provider: "antigravity".into(), kind: "antigravity".into(), id: "default".into(), name: "Antigravity".into(), short_name: "Antigravity".into(),
            label: None, signed_in_as: None, plan: None, installed: true, signed_in: true, complete: true, removed: false, state: None,
        };
        let listed = AgentModel {
            provider: "antigravity".into(), id: "gemini-5".into(), name: "Gemini 5".into(), aliases: vec![], efforts: vec![],
            default_effort: None, speeds: vec![], hidden: false, retiring: false, provisional: false,
        };
        let catalog = AgentCatalog { accounts: vec![account], models: vec![listed], unavailable: vec![], generations: BTreeMap::new() };
        let picks = ModelRef { provider: "antigravity".into(), id: "default".into(), variant: None };
        assert_eq!(catalog.readiness(&picks, None).unwrap()["runs"], true);
        assert_eq!(catalog.starting(picks.clone()).map(|model| model.id), Some("default".into()));
        // One that really is gone still says so.
        let gone = ModelRef { provider: "antigravity".into(), id: "gemini-3".into(), variant: None };
        assert_eq!(catalog.readiness(&gone, None).unwrap()["missing"], "gone");
    }
}
