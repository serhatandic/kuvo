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
    /// When its agent last listed them (ms), as the adapter keeps it. None: not known.
    #[serde(skip)]
    pub listed_at: Option<u64>,
}

/// When the list kept in `file` was last confirmed by its agent.
pub(crate) fn listed_at(file: &std::path::Path) -> Option<u64> {
    let at = std::fs::metadata(file).ok()?.modified().ok()?;
    u64::try_from(at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis()).ok()
}

/// Codex names its models even when its maker doesn't answer: from what it kept, or from a list
/// built into it. Only the file it keeps the maker's answer in tells the two apart. It asks again
/// once that's a few minutes old, so one written this lately is an answer.
pub(crate) fn maker_answered(cache: &std::path::Path) -> std::io::Result<()> {
    let recent = listed_at(cache)
        .is_some_and(|at| kuvo_store::now_ms_u64().saturating_sub(at) < 10 * 60_000);
    recent.then_some(()).ok_or_else(|| std::io::Error::other("Its maker didn't answer."))
}

/// The list kept in `file` was confirmed just now, unchanged.
pub(crate) fn confirmed(file: &std::path::Path) {
    if let Ok(file) = std::fs::File::options().write(true).open(file) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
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

/// A model an account gained since its list was last known here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Arrival {
    pub id: String,
    pub name: String,
    /// When it was first listed (ms).
    pub at: u64,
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
    pub arrivals: Arrivals,
}

/// The version a model's name says: "Opus 5.6" and "Opus 5.5" differ, "Opus 5.6 (1M)" doesn't.
pub(crate) fn version_said(name: &str) -> &str {
    let from = name.find(|c: char| c.is_ascii_digit()).unwrap_or(name.len());
    let rest = &name[from..];
    let to = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
    rest[..to].trim_end_matches('.')
}

/// What an agent's list gained while this box runs.
#[derive(Debug, Default)]
pub(crate) struct Arrivals {
    /// The last list its agent confirmed, by id and name: a failed read says nothing against it.
    seen: Option<Vec<(String, String)>>,
    new: Vec<Arrival>,
}

impl Arrivals {
    /// Compares a list its agent confirmed with the one before: a model not listed then, or an
    /// alias that moved to another version, is new. The first list known here has nothing new.
    pub fn compare(&mut self, listed: Vec<(String, String)>) {
        if listed.is_empty() {
            return;
        }
        if let Some(seen) = &self.seen {
            let at = kuvo_store::now_ms_u64();
            for (id, name) in &listed {
                let known = seen.iter().any(|(old, was)| {
                    old == id && version_said(was) == version_said(name)
                });
                // An alias whose version is listed under another id already brought nothing.
                if !known && !seen.iter().any(|(_, was)| was == name) {
                    self.new.retain(|one| &one.id != id);
                    self.new.push(Arrival { id: id.clone(), name: name.clone(), at });
                }
            }
        }
        self.new.retain(|one| listed.iter().any(|(id, _)| id == &one.id));
        self.seen = Some(listed);
    }

    /// Each until the box stops.
    pub fn new(&self) -> &[Arrival] {
        &self.new
    }
}

impl ModelCache {
    fn compare(&mut self, models: &Models) {
        if models.state.is_some() {
            return;
        }
        let own = models.models.iter().filter(|model| !model.provisional && !model.hidden);
        self.arrivals.compare(own.map(|model| (model.id.clone(), model.name.clone())).collect());
    }

    pub fn clear(&mut self) {
        *self = Self {
            epoch: self.epoch + 1,
            ..Self::default()
        };
    }
}

/// How an account's models are read.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Read {
    /// As they're known, starting nothing.
    Known,
    /// As they were last listed, by its agent started for it where they never were.
    Listed,
    /// As its agent lists them now.
    Anew,
}

impl Roster {
    pub async fn catalog(&self, refresh: bool) -> Vec<CatalogEntry> {
        join_all(self.all().iter().map(|entry| entry.catalog(refresh))).await
    }

    /// `catalog` as far as it's known: no agent is started for it.
    pub async fn known_catalog(&self) -> Vec<CatalogEntry> {
        join_all(self.all().iter().map(|entry| entry.read_catalog(Read::Known))).await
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

    /// The models it gained since its list was last known here, each until the box stops.
    pub(crate) async fn arrivals(&self) -> Vec<Arrival> {
        self.model_cache.lock().await.arrivals.new().to_vec()
    }

    /// Asks its agent for its models now, whenever it last did, without a turn: the list it
    /// answered with. An error is no answer, never an empty list. What was known stays known.
    pub(crate) async fn ask(&self) -> std::io::Result<Models> {
        // (What's kept is what the answer is compared with, also just after the box started.)
        let before = self.catalog(false).await;
        if !before.status.as_ref().is_ok_and(|status| status.installed && status.signed_in) {
            return Err(std::io::Error::other("It isn't signed in here."));
        }
        // Asking can start a program in the account's folder: never while it's signing in.
        // (Looked at, not held: a sign-in that starts meanwhile needn't wait, and drops the answer.)
        drop(self.admission()?);
        let epoch = self.model_cache.lock().await.epoch;
        let models = self.agent.ask_models().await?;
        let mut cache = self.model_cache.lock().await;
        if cache.epoch != epoch {
            return Err(std::io::Error::other("Its sign-in changed while it was asked."));
        }
        // (A read that started before this answer has nothing to add to it.)
        cache.next += 1;
        cache.applied = cache.next;
        cache.compare(&models);
        cache.last = Some(models.clone());
        Ok(models)
    }

    pub(crate) async fn catalog(&self, refresh: bool) -> CatalogEntry {
        self.read_catalog(if refresh { Read::Anew } else { Read::Listed }).await
    }

    async fn read_catalog(&self, how: Read) -> CatalogEntry {
        let refresh = how == Read::Anew;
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
            let answer = if !runnable {
                None
            } else if refresh && self.account.kind == AgentKind::Claude {
                // A picker refresh can start a probe, even for a default account
                // signed in outside Kuvo. Reserve it under the same gate as sign-in.
                let gate = self.admission().ok();
                if self.model_cache.lock().await.epoch != epoch {
                    continue;
                }
                Some(self.agent.models(gate.is_some()).await)
            } else if how == Read::Known {
                Some(self.agent.known_models().await)
            } else {
                Some(self.agent.models(refresh).await)
            };
            let mut cache = self.model_cache.lock().await;
            if cache.epoch != epoch {
                continue;
            }
            let unavailable = answer.as_ref().is_some_and(Result::is_err);
            let answer = answer.and_then(Result::ok);
            let identity = status.as_ref().ok().and_then(|status| status.identity.as_ref().or(status
                .label
                .as_ref()
                .filter(|_| !status.label_describes_method))).cloned();
            let changed = identity.is_some() && cache.identity != identity;
            // What's only known never stands over what its agent lists meanwhile or has listed: it's
            // kept where no list of its own is yet, and says nothing about a listing that runs.
            let known = how == Read::Known;
            let own = answer.as_ref().is_some_and(|models| models.complete);
            let listed = cache.last.as_ref().is_some_and(|models| models.complete)
                && !(changed && cache.identity.is_some());
            let kept = if known { own && !listed } else { read >= cache.applied };
            if kept {
                if !known {
                    cache.applied = read;
                }
                if changed {
                    cache.identity = identity;
                    cache.next_discovery = None;
                    cache.arrivals = Arrivals::default();
                }
                if let Some(models) = &answer {
                    cache.compare(models);
                }
                cache.last = answer.clone();
            }
            let models = if known && (own || !listed) { answer } else { cache.last.clone() };
            // A failed current read is not confirmation of the previous list.
            let models = models.filter(|_| runnable && !unavailable);
            // Passive reads follow the default account's probe without starting it.
            // Added accounts also resume an interrupted sign-in probe after restart.
            let added = self.account.id != "default";
            let pending = self.account.kind == AgentKind::Claude
                && models.as_ref().is_some_and(|list| {
                    (added || refresh || list.state != Some(ModelsState::NotRead))
                        && list.models.iter().any(|m| m.provisional)
                });
            if pending && added && how == Read::Listed
                && cache.next_discovery.is_none_or(|at| Instant::now() >= at)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(models: &[(&str, &str)]) -> Models {
        Models {
            complete: true,
            models: models.iter().map(|(id, name)| Model { id: (*id).into(), name: (*name).into(), ..Model::default() }).collect(),
            ..Models::default()
        }
    }

    fn new(cache: &ModelCache) -> Vec<&str> {
        cache.arrivals.new().iter().map(|one| one.name.as_str()).collect()
    }

    #[test]
    fn a_model_is_new_when_it_wasnt_listed_or_its_alias_moved_to_another_version() {
        let mut cache = ModelCache::default();
        cache.compare(&listed(&[("opus", "Opus 5.5"), ("sonnet", "Sonnet 5.6")]));
        assert!(new(&cache).is_empty(), "the first list has nothing to compare with");
        cache.compare(&listed(&[("opus", "Opus 5.5 (1M context)"), ("sonnet", "Sonnet 5.6")]));
        assert!(new(&cache).is_empty(), "other words for the same version aren't news");
        cache.compare(&listed(&[("opus", "Opus 5.6"), ("sonnet", "Sonnet 5.6"), ("claude-opus-5-5", "Opus 5.5 (1M context)")]));
        assert_eq!(new(&cache), ["Opus 5.6"], "the older version under its own id isn't new");
        cache.compare(&listed(&[("sonnet", "Sonnet 5.6")]));
        assert!(new(&cache).is_empty(), "one that's gone again isn't offered as new");
    }

    #[test]
    fn a_list_that_isnt_its_agents_own_is_never_compared() {
        let mut cache = ModelCache::default();
        cache.compare(&listed(&[("opus", "Opus 5.5")]));
        let mut guess = listed(&[("haiku", "Haiku")]);
        guess.state = Some(ModelsState::Reading);
        cache.compare(&guess);
        let mut provisional = listed(&[("default", "Codex (its default model)")]);
        provisional.models[0].provisional = true;
        cache.compare(&provisional);
        assert!(new(&cache).is_empty());
        cache.compare(&listed(&[("opus", "Opus 5.5"), ("fable", "Fable 5.2")]));
        assert_eq!(new(&cache), ["Fable 5.2"]);
    }
}
