//! Model and account snapshots attributed to their owning provider.

use crate::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{Account, AgentKind},
    roster::{Entry, Roster},
};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use tokio::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct Models {
    pub generation: Option<String>,
    pub complete: bool,
    pub models: Vec<Model>,
    /// Why these are only the agent's usual aliases rather than its own list: a state code
    /// clients word. None once the agent has listed its models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ModelsState>,
}

/// A coding agent's model list that isn't known yet, as a state code clients word.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelsState {
    /// Its agent hasn't listed them here yet.
    NotRead,
    /// The box is asking its agent now.
    Reading,
    /// Its agent didn't answer in time.
    TimedOut,
    /// Its agent didn't list its models (a refusal, or an answer the box couldn't read).
    Unreadable,
}

impl ModelsState {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotRead => "notRead",
            Self::Reading => "reading",
            Self::TimedOut => "timedOut",
            Self::Unreadable => "unreadable",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub efforts: Vec<String>,
    /// The agent's reported default, not a user's selected level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
    pub speeds: Vec<Speed>,
    pub hidden: bool,
    pub retiring: bool,
    pub provisional: bool,
    /// How much it holds, in tokens, where its agent says (or its list does).
    pub context: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct Speed {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

pub struct CatalogEntry {
    pub account: Account,
    pub status: Result<AccountStatus, CheckFailure>,
    pub models: Option<Models>,
    pub unavailable: bool,
}

#[derive(Default)]
pub(crate) struct ModelCache {
    epoch: u64,
    next: u64,
    applied: u64,
    last: Option<Models>,
    identity: Option<String>,
    next_discovery: Option<Instant>,
}

impl ModelCache {
    pub fn clear(&mut self) {
        *self = Self {
            epoch: self.epoch + 1,
            ..Self::default()
        };
    }
}

impl Roster {
    pub async fn catalog(&self, refresh: bool) -> Vec<CatalogEntry> {
        join_all(self.all().iter().map(|entry| entry.catalog(refresh))).await
    }
}

impl Entry {
    pub(crate) async fn known_window(&self, id: &str) -> Option<u64> {
        self.model_cache
            .lock()
            .await
            .last
            .as_ref()?
            .models
            .iter()
            .find(|model| model.id == id || model.aliases.iter().any(|alias| alias == id))?
            .context
    }

    /// Whether its last list is every model it runs (one missing from it is gone).
    pub(crate) async fn lists_every_model(&self) -> bool {
        self.model_cache
            .lock()
            .await
            .last
            .as_ref()
            .is_some_and(|models| models.complete)
    }

    async fn catalog(&self, refresh: bool) -> CatalogEntry {
        loop {
            let (epoch, read) = {
                let mut cache = self.model_cache.lock().await;
                cache.next += 1;
                (cache.epoch, cache.next)
            };
            let status = self.status(refresh).await;
            let runnable = !self.account.pending_sign_in && status
                .as_ref()
                .is_ok_and(|status| status.installed && status.signed_in);
            let answer = if runnable {
                Some(self.agent.models(refresh).await)
            } else {
                None
            };
            let mut cache = self.model_cache.lock().await;
            if cache.epoch != epoch {
                continue;
            }
            let unavailable = answer.as_ref().is_some_and(Result::is_err);
            if read >= cache.applied {
                cache.applied = read;
                if let Ok(status) = &status
                    && let Some(identity) = status.identity.as_ref().or(status
                        .label
                        .as_ref()
                        .filter(|_| !status.label_describes_method))
                    && cache.identity.as_ref() != Some(identity)
                {
                    cache.last = None;
                    cache.identity = Some(identity.clone());
                    cache.next_discovery = None;
                }
                match answer {
                    Some(Ok(models)) => cache.last = Some(models),
                    None => cache.last = None,
                    Some(Err(_)) => cache.last = None,
                }
            }
            // A failed current read is not confirmation of the previous list.
            let models = (runnable && !unavailable).then(|| cache.last.clone()).flatten();
            // An added Claude account was signed in here. Resume that sign-in's probe
            // if a restart or a failed attempt left it without a list. Never launch the
            // user's Terminal account just because a client read the picker.
            let pending = self.account.kind == AgentKind::Claude
                && self.account.id != "default"
                && models.as_ref().is_some_and(|list| list.models.iter().any(|m| m.provisional));
            if pending
                && (refresh || cache.next_discovery.is_none_or(|at| Instant::now() >= at))
                && let Ok(_gate) = self.admission()
            {
                cache.next_discovery = Some(Instant::now() + Duration::from_secs(30));
                drop(cache);
                self.agent.discover_signed_in_models().await;
            }
            return CatalogEntry {
                account: self.account.clone(),
                status,
                models,
                // Keep the fallback visible, but let open pickers retry across a missed event.
                unavailable: unavailable || pending,
            };
        }
    }
}
