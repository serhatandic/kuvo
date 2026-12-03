//! The picker contract supplied by the coding-agent and usage runtimes.

use std::{collections::BTreeMap, future::Future, io, pin::Pin};

use serde::Serialize;
use serde_json::{Value, json};

use crate::models::{ModelRef, ModelSpeed};

pub type CatalogRead<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

pub trait AgentModelSource: Send + Sync {
    fn catalog(&self, refresh: bool) -> CatalogRead<'_, AgentCatalog>;
    /// A current plan reading that proves room, or names an exhausted window's reset.
    fn plan_limit_reset(&self, _provider: &str, _model: &str, _stopped_at: u64, _model_scoped: bool) -> Option<u64> { None }
    fn plan_limit_changes(&self) -> Option<tokio::sync::watch::Receiver<u64>> { None }
    /// Read only this provider's account, without a model listing or token refresh.
    fn signed_out_name<'a>(&'a self, _provider: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    /// The agent's own resolved level for this saved conversation, where it reported one.
    fn session_effort<'a>(&'a self, _session: &'a str, _provider: &'a str, _model: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn session_folder<'a>(&'a self, session: &'a str) -> CatalogRead<'a, Option<String>>;
}

pub struct AgentCatalog {
    pub accounts: Vec<ModelAccount>,
    pub models: Vec<AgentModel>,
    /// Unknown while the runtime has not read the user's lists.
    pub auto: Option<Vec<AutoModel>>,
    pub unavailable: Vec<String>,
    pub generations: BTreeMap<String, String>,
}

pub struct ModelAccount {
    pub provider: String,
    pub kind: String,
    pub id: String,
    pub name: String,
    pub label: Option<String>,
    pub signed_in_as: Option<String>,
    pub plan: Option<String>,
    pub installed: bool,
    pub signed_in: bool,
    pub complete: bool,
}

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

pub struct AutoModel {
    pub id: String,
    pub name: String,
    pub entry_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OfferedAccount<'a> {
    agent: &'a str,
    id: &'a str,
    agent_name: &'a str,
    name: &'a str,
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
        self.account(provider)
            .is_some_and(|account| account.installed && account.signed_in)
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
            .filter(|account| account.installed && account.signed_in && !self.complete(account))
            .map(|account| account.provider.as_str())
            .collect()
    }

    pub(crate) fn starting(&self, mut wanted: ModelRef) -> Option<ModelRef> {
        if wanted.provider == "auto" {
            let Some(auto) = &self.auto else {
                return Some(wanted);
            };
            let list = auto
                .iter()
                .find(|list| list.id == wanted.id)
                .or_else(|| auto.first())?;
            return (list.entry_count > 0).then(|| ModelRef {
                id: list.id.clone(),
                variant: None,
                ..wanted
            });
        }
        let account = self
            .account(&wanted.provider)
            .filter(|account| account.installed && account.signed_in)?;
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

    /// What a conversation on `model`, one of the coding agents' own (or a Custom Auto list), can
    /// do now, as `kuvo/sessions/models` says it: its name and whether it runs, and where it can't,
    /// why and what fixes it (`refusal`, `action`, in the engine's catalog's words). None where it
    /// isn't one of theirs, or can't be said yet (its agent's models still being listed). `known`:
    /// the name it was last listed by, for one no longer listed.
    pub(crate) fn readiness(&self, model: &ModelRef, known: Option<&str>) -> Option<Value> {
        let mut default_effort = None;
        let (name, missing) = if model.provider == "auto" {
            // A list deleted runs on the first, as the agents run it.
            let lists = self.auto.as_ref()?;
            match lists.iter().find(|list| list.id == model.id).or_else(|| lists.first()) {
                Some(list) if list.entry_count > 0 => (Some(list.name.as_str()), None),
                Some(list) => (Some(list.name.as_str()), Some(Missing::Gone(None))),
                None => (None, Some(Missing::Gone(None))),
            }
        } else {
            let listed = self
                .models
                .iter()
                .filter(|entry| entry.provider == model.provider)
                .find(|entry| entry.id == model.id || entry.aliases.contains(&model.id));
            let name = listed.map(|entry| entry.name.as_str());
            default_effort = listed.and_then(|entry| entry.default_effort.as_deref());
            match self.account(&model.provider) {
                // An account you removed: its models went with it.
                None => (name, Some(Missing::Gone(None))),
                Some(account) if !account.installed => (name, Some(Missing::Install(account))),
                Some(account) if !account.signed_in => (name, Some(Missing::SignIn(account))),
                Some(_) if listed.is_some() => (name, None),
                // Signed in with none listed, or only its agent's usual ones, or from an agent
                // that can't say its list is all it runs: one missing may still run.
                Some(account) if self.unavailable.contains(&model.provider) || !self.complete(account) => return None,
                Some(account) => (name, Some(Missing::Gone(Some(account)))),
            }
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
            answer["account"] = json!({ "id": account.provider, "name": account.name });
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
        let models = self
            .models
            .iter()
            .filter(|model| self.runs(&model.provider))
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
            });
        let auto = self.auto.iter().flatten().filter(|list| list.entry_count > 0).map(|list| {
            json!({"providerID": "auto", "id": list.id, "name": list.name, "side": "agents", "aliases": [], "efforts": []})
        });
        models.chain(auto)
    }

    pub(crate) fn provider(&self, id: &str) -> Value {
        if id == "auto" {
            return json!({"id": id, "name": "Custom Auto"});
        }
        let Some(account) = self.account(id) else {
            return json!({"id": id, "name": id});
        };
        let default = self
            .accounts
            .iter()
            .find(|candidate| candidate.kind == account.kind && candidate.id == "default");
        let agent_name = default.map_or(account.name.as_str(), |default| default.name.as_str());
        let name = account
            .label
            .as_deref()
            .or(account.signed_in_as.as_deref())
            .unwrap_or(&account.name);
        let mut provider = json!({
            "id": id, "name": account.name,
            "account": OfferedAccount { agent: &account.kind, id: &account.id, agent_name, name, plan: account.plan.as_deref() },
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
    /// No longer among its account's models (none: the account itself is gone).
    Gone(Option<&'a ModelAccount>),
}

impl<'a> Missing<'a> {
    fn account(&self) -> Option<&'a ModelAccount> {
        match *self {
            Missing::SignIn(account) | Missing::Install(account) => Some(account),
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
