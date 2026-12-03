//! Custom Auto model-list storage. It is separate from the approval mode.
//! The turn handover owner decides when and how to use a list.
use kuvo_store::{files, locks::OwnedLock};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

pub const PROVIDER: &str = "auto";
pub const EMPTY: &str =
    "That Custom Auto list is empty: add models to it in Settings › Custom Auto.";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Entry {
    #[serde(rename = "providerID")]
    pub provider: String,
    #[serde(rename = "modelID")]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}
impl Entry {
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider, self.model)
    }
    pub(crate) fn model_ref(&self) -> crate::session::ModelRef {
        crate::session::ModelRef {
            provider: self.provider.clone(),
            id: self.model.clone(),
            variant: self.variant.clone(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct List {
    pub id: String,
    pub name: String,
    pub entries: Vec<Entry>,
}
impl List {
    pub fn revision(&self) -> String {
        hex::encode(Sha256::digest(
            serde_json::to_vec(self).expect("model list"),
        ))
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Provider,
    Model,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Limit {
    pub key: String,
    pub until: i64,
    pub scope: Scope,
    pub known: bool,
}
impl Limit {
    /// Whether it holds back `provider`: the account, or one of its models.
    fn holds(&self, provider: &str) -> bool {
        self.key
            .strip_prefix(provider)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }
}
/// The last checked sign-in, kept beside the holds so a change while the box
/// was off can release them. Only fingerprints of the account identifiers are saved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct SeenSignIn {
    signed_in: bool,
    identity: Option<String>,
    label: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub lists: Vec<List>,
    pub limits: Vec<Limit>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    sign_ins: BTreeMap<String, SeenSignIn>,
}
impl Default for Saved {
    fn default() -> Self {
        Self {
            lists: vec![List {
                id: "auto".into(),
                name: "Custom Auto".into(),
                entries: vec![],
            }],
            limits: vec![],
            sign_ins: BTreeMap::new(),
        }
    }
}
#[derive(Clone)]
pub struct Store {
    file: PathBuf,
    lock: PathBuf,
}
#[derive(Debug)]
pub enum Error {
    Stale,
    Invalid(&'static str),
    Disk(io::Error),
}
impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Disk(value)
    }
}
impl Store {
    pub fn new(home: &Path) -> Self {
        Self {
            file: home.join("agents/auto.json"),
            lock: home.join("run/auto.lock"),
        }
    }
    fn load(&self) -> io::Result<Saved> {
        let Some(bytes) = files::read(&self.file)? else { return Ok(Saved::default()) };
        let raw: serde_json::Map<String, Value> = serde_json::from_slice(&bytes)?;
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "The saved Custom Auto lists couldn't be read.");
        let mut kept = Saved::default();
        // Before there were lists, entries were saved at the top level.
        let entries = |value: Option<&Value>| -> io::Result<Vec<Entry>> {
            let Some(value) = value else { return Ok(Vec::new()) };
            let mut entries: Vec<Entry> = serde_json::from_value(value.clone())?;
            for entry in &mut entries {
                if entry.provider == PROVIDER {
                    return Err(invalid());
                }
                if entry.variant.as_deref() == Some("") {
                    entry.variant = None;
                }
            }
            Ok(fold(entries, |_| None))
        };
        if let Some(lists) = raw.get("lists") {
            let lists = lists.as_array().filter(|lists| !lists.is_empty()).ok_or_else(invalid)?;
            let mut seen = BTreeSet::new();
            kept.lists = lists.iter().map(|list| {
                let id = list["id"].as_str().filter(|id| valid_id(id) && seen.insert(id.to_string()))
                    .ok_or_else(invalid)?.to_owned();
                let name = match list.get("name") {
                    Some(name) => clean_name(name.as_str().ok_or_else(invalid)?),
                    None => clean_name(""),
                };
                Ok(List { id, name, entries: entries(list.get("entries"))? })
            }).collect::<io::Result<Vec<_>>>()?;
        } else {
            kept.lists[0].entries = entries(raw.get("entries"))?;
        }
        if let Some(sign_ins) = raw.get("sign_ins") {
            kept.sign_ins = serde_json::from_value(sign_ins.clone())?;
        }
        if let Some(limits) = raw.get("limits") {
            kept.limits = serde_json::from_value(limits.clone())?;
            if kept.limits.iter().any(|limit| limit.key.is_empty()) {
                return Err(invalid());
            }
        }
        Ok(kept)
    }
    fn save(&self, kept: &Saved) -> io::Result<()> {
        files::write_secret(&self.file, &serde_json::to_vec_pretty(kept)?)
    }
    fn locked(&self) -> io::Result<OwnedLock> {
        OwnedLock::acquire(&self.lock, Duration::from_secs(15))
    }
    pub fn read(&self, now: i64) -> io::Result<Saved> {
        let _guard = self.locked()?;
        let mut kept = self.load()?;
        let before = kept.limits.len();
        kept.limits.retain(|l| l.until > now);
        if kept.limits.len() != before {
            self.save(&kept)?;
        }
        Ok(kept)
    }
    pub async fn has_models(&self, list: &str) -> io::Result<bool> {
        let store = self.clone();
        let list = list.to_owned();
        tokio::task::spawn_blocking(move || {
            let saved = store.read(crate::turn_projection::now() as i64)?;
            Ok(saved
                .lists
                .iter()
                .find(|entry| entry.id == list)
                .or(saved.lists.first())
                .is_some_and(|entry| !entry.entries.is_empty()))
        })
        .await?
    }
    /// Resolve a saved list on its use, not at startup. Each maker/account and alias is
    /// asked only once per selection. Keep the unavailable choices too: the turn explains why.
    pub async fn choices(&self, list: &str, roster: &crate::roster::Roster) -> io::Result<Choices> {
        let store = self.clone();
        let saved =
            tokio::task::spawn_blocking(move || store.read(crate::turn_projection::now() as i64))
                .await??;
        let Some(list) = saved
            .lists
            .iter()
            .find(|each| each.id == list)
            .or(saved.lists.first())
        else {
            return Ok(Choices::default());
        };
        // Only alias resolution is needed to fold names before choosing.
        // Ask distinct entries together, with one bounded request per name.
        let distinct = list
            .entries
            .iter()
            .map(|entry| (entry.key(), entry))
            .collect::<BTreeMap<_, _>>();
        let aliases =
            futures_util::future::join_all(distinct.into_iter().map(|(key, entry)| async move {
                let owner = crate::accounts::Provider::of_model(&entry.provider)
                    .and_then(|provider| roster.find(&provider));
                let own = match owner {
                    Some(owner) => tokio::time::timeout(
                        Duration::from_secs(3),
                        owner.agent.concrete_model(&entry.model),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten(),
                    None => None,
                };
                (key, own)
            }))
            .await
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        let mut choices = Choices {
            limits: saved.limits,
            ..Default::default()
        };
        let mut seen = BTreeSet::new();
        for entry in &list.entries {
            let mut named = entry.clone();
            if let Some(Some(own)) = aliases.get(&entry.key()) {
                named.model = own.clone();
            }
            if !seen.insert(named.clone()) {
                continue;
            }
            let owner = crate::accounts::Provider::of_model(&named.provider)
                .and_then(|provider| roster.find(&provider));
            let mut account_name = owner
                .map(|owner| owner.account.kind.display_name().to_owned())
                .unwrap_or_else(|| named.provider.clone());
            if let Some(owner) = owner.filter(|owner| owner.account.id != "default") {
                account_name.push_str(" · ");
                account_name.push_str(owner.account.label.as_deref().unwrap_or("Another account"));
            }
            let reason = choices
                .held(&named)
                .cloned()
                .map(Unavailable::Held)
                .or_else(|| owner.is_none().then_some(Unavailable::Missing));
            choices.all.push(Choice {
                model_name: named.model.clone(),
                entry: named,
                account_name,
                reason,
            });
        }
        Ok(choices)
    }
    pub async fn candidates(
        &self,
        list: &str,
        roster: &crate::roster::Roster,
    ) -> io::Result<Vec<Entry>> {
        let mut choices = self.choices(list, roster).await?;
        let mut available = vec![];
        for index in 0..choices.all.len() {
            choices.check(index, roster).await;
            if choices.all[index].reason.is_none() {
                available.push(choices.all[index].entry.clone());
            }
        }
        Ok(available)
    }
    pub fn hold(&self, hold: Limit) -> io::Result<()> {
        let _guard = self.locked()?;
        let mut saved = self.load()?;
        let now = crate::turn_projection::now() as i64;
        saved
            .limits
            .retain(|limit| limit.until > now && limit.key != hold.key);
        saved.limits.push(hold);
        self.save(&saved)
    }

    pub fn change(
        &self,
        id: &str,
        revision: Option<&str>,
        name: Option<&str>,
        entries: Option<Vec<Entry>>,
        add: bool,
        now: i64,
    ) -> Result<Saved, Error> {
        if !valid_id(id) || matches!(id, "order" | "limits") {
            return Err(Error::Invalid("Invalid list id."));
        }
        if name.is_some_and(|s| s.trim().is_empty()) {
            return Err(Error::Invalid("Send a name."));
        }
        let _guard = self.locked()?;
        let mut kept = self.load()?;
        kept.limits.retain(|l| l.until > now);
        let position = kept.lists.iter().position(|l| l.id == id);
        if add && position.is_some()
            || !add && position.is_none_or(|i| revision != Some(&kept.lists[i].revision()))
        {
            return Err(Error::Stale);
        }
        if let Some(i) = position {
            let list = &mut kept.lists[i];
            if let Some(name) = name {
                list.name = clean_name(name);
            }
            if let Some(entries) = entries {
                list.entries = fold(entries, |_| None);
            }
        } else {
            kept.lists.push(List {
                id: id.into(),
                name: clean_name(name.unwrap_or_default()),
                entries: fold(entries.unwrap_or_default(), |_| None),
            });
        }
        self.save(&kept)?;
        Ok(kept)
    }
    pub fn reorder(&self, ids: &[String], was: &[String], now: i64) -> Result<Saved, Error> {
        let _guard = self.locked()?;
        let mut kept = self.load()?;
        kept.limits.retain(|l| l.until > now);
        let actual = kept.lists.iter().map(|l| l.id.clone()).collect::<Vec<_>>();
        if was != actual {
            return Err(Error::Stale);
        }
        if ids.len() != actual.len()
            || ids.iter().collect::<BTreeSet<_>>().len() != actual.len()
            || ids.iter().any(|id| !actual.contains(id))
        {
            return Err(Error::Invalid("Send every list id once."));
        }
        kept.lists = ids
            .iter()
            .map(|id| {
                kept.lists
                    .iter()
                    .find(|l| l.id == *id)
                    .expect("validated id")
                    .clone()
            })
            .collect();
        self.save(&kept)?;
        Ok(kept)
    }
    pub fn remove(&self, id: &str, revision: Option<&str>, now: i64) -> Result<Saved, Error> {
        let _guard = self.locked()?;
        let mut kept = self.load()?;
        kept.limits.retain(|l| l.until > now);
        if kept
            .lists
            .iter()
            .find(|l| l.id == id)
            .is_none_or(|l| revision != Some(&l.revision()))
        {
            return Err(Error::Stale);
        }
        if kept.lists.len() == 1 {
            return Err(Error::Invalid("Keep one list at least."));
        }
        kept.lists.retain(|l| l.id != id);
        self.save(&kept)?;
        Ok(kept)
    }
    /// A confirmed account observation, with an explicit successful sign-in
    /// always releasing its holds, even if the same identity signed in again.
    fn note_sign_in(
        &self,
        provider: &str,
        status: Option<&crate::account_check::AccountStatus>,
        explicit: bool,
        now: i64,
    ) -> io::Result<bool> {
        let _guard = self.locked()?;
        let mut kept = self.load()?;
        let before = kept.sign_ins.get(provider);
        let digest = |value: &String| hex::encode(Sha256::digest(value.as_bytes()));
        let seen = status
            .filter(|status| !status.unchecked)
            .map(|status| SeenSignIn {
                signed_in: status.signed_in,
                identity: status
                    .signed_in
                    .then(|| {
                        status
                            .identity
                            .as_ref()
                            .map(digest)
                            .or_else(|| before?.identity.clone())
                    })
                    .flatten(),
                label: status
                    .signed_in
                    .then(|| {
                        status
                            .label
                            .as_ref()
                            .map(digest)
                            .or_else(|| before?.label.clone())
                    })
                    .flatten(),
            });
        let anew = explicit
            || seen.as_ref().zip(before).is_some_and(|(seen, before)| {
                seen.signed_in
                    && (!before.signed_in
                        || before.identity.is_some() && before.identity != seen.identity
                        || before.label.is_some() && before.label != seen.label)
            });
        let changed = seen.as_ref().is_some_and(|seen| Some(seen) != before);
        if let Some(seen) = seen {
            kept.sign_ins.insert(provider.to_owned(), seen);
        }
        let released = anew
            && kept
                .limits
                .iter()
                .any(|limit| limit.until > now && limit.holds(provider));
        if released {
            kept.limits
                .retain(|limit| limit.until > now && !limit.holds(provider));
        }
        if changed || released {
            self.save(&kept)?;
        }
        Ok(released)
    }

    pub(crate) async fn observe_sign_in(
        &self,
        provider: &crate::accounts::Provider,
        status: Option<crate::account_check::AccountStatus>,
        explicit: bool,
        feed: &crate::feed::Feed,
    ) {
        if !explicit && status.as_ref().is_none_or(|status| status.unchecked) {
            return;
        }
        let store = self.clone();
        let key = provider.to_string();
        let now = crate::turn_projection::now() as i64;
        match tokio::task::spawn_blocking(move || {
            store.note_sign_in(&key, status.as_ref(), explicit, now)
        })
        .await
        {
            Ok(Ok(true)) => feed.emit("kuvo.auto.updated", serde_json::json!({})),
            Ok(Ok(false)) => {}
            Ok(Err(error)) => {
                eprintln!("Kuvo could not let Custom Auto try {provider} again: {error}")
            }
            Err(error) => eprintln!("Kuvo could not let Custom Auto try {provider} again: {error}"),
        }
    }

    pub fn clear(&self, provider: Option<&str>, now: i64) -> Result<(), Error> {
        let _guard = self.locked()?;
        let mut kept = self.load()?;
        if let Some(provider) = provider {
            kept.limits.retain(|l| l.until > now && !l.holds(provider));
        } else {
            kept.limits.clear();
        }
        self.save(&kept)?;
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub enum Unavailable {
    Held(Limit),
    SignedOut,
    Missing,
}
#[derive(Clone, Debug)]
pub struct Choice {
    pub entry: Entry,
    pub account_name: String,
    pub model_name: String,
    pub reason: Option<Unavailable>,
}
impl Choice {
    pub fn display(&self, whole: bool) -> String {
        if whole {
            self.account_name.clone()
        } else {
            format!(
                "{} ({}{})",
                self.account_name,
                self.model_name,
                self.entry
                    .variant
                    .as_ref()
                    .map(|variant| format!(", {variant}"))
                    .unwrap_or_default()
            )
        }
    }
}
#[derive(Default)]
pub struct Choices {
    pub all: Vec<Choice>,
    pub limits: Vec<Limit>,
    accounts: BTreeMap<String, bool>,
    models: BTreeMap<String, crate::catalog::Models>,
}
fn find_model<'a>(
    listed: &'a crate::catalog::Models,
    entry: &Entry,
    kind: crate::accounts::AgentKind,
) -> Option<&'a crate::catalog::Model> {
    let id = if kind == crate::accounts::AgentKind::OpenCode {
        std::borrow::Cow::Owned(entry.key())
    } else {
        std::borrow::Cow::Borrowed(entry.model.as_str())
    };
    listed.models.iter().find(|model| {
        model.id.as_str() == id.as_ref()
            || model
                .aliases
                .iter()
                .any(|alias| alias.as_str() == id.as_ref())
    })
}

impl Choices {
    /// Read each account/catalog only when a candidate is needed. Held models
    /// need neither a native process nor an account probe.
    pub async fn check(&mut self, index: usize, roster: &crate::roster::Roster) {
        let choice = &mut self.all[index];
        if matches!(&choice.reason,Some(Unavailable::Held(limit)) if limit.until<=crate::turn_projection::now() as i64)
        {
            choice.reason = None;
        }
        if choice.reason.is_some() {
            return;
        }
        let Some(owner) = crate::accounts::Provider::of_model(&choice.entry.provider)
            .and_then(|provider| roster.find(&provider))
        else {
            choice.reason = Some(Unavailable::Missing);
            return;
        };
        let account = owner.account.provider().to_string();
        let signed = if let Some(signed) = self.accounts.get(&account) {
            *signed
        } else {
            let signed = tokio::time::timeout(Duration::from_secs(10), owner.status(false))
                .await
                .ok()
                .and_then(Result::ok)
                .is_none_or(|status| status.signed_in);
            self.accounts.insert(account.clone(), signed);
            signed
        };
        if !signed {
            choice.reason = Some(Unavailable::SignedOut);
            return;
        }
        self.name(index, roster).await;
        let choice = &mut self.all[index];
        if owner.account.kind == crate::accounts::AgentKind::OpenCode
            && self.models.get(&account).is_some_and(|listed| {
                listed.complete
                    && !listed.models.is_empty()
                    && find_model(listed, &choice.entry, owner.account.kind).is_none()
            })
        {
            choice.reason = Some(Unavailable::Missing);
        }
    }
    /// Resolve names on demand. A held entry needs its catalog only when we explain why it cannot run.
    pub async fn name(&mut self, index: usize, roster: &crate::roster::Roster) {
        let choice = &mut self.all[index];
        let Some(owner) = crate::accounts::Provider::of_model(&choice.entry.provider)
            .and_then(|provider| roster.find(&provider))
        else {
            return;
        };
        let account = owner.account.provider().to_string();
        if !self.models.contains_key(&account) {
            let listed = tokio::time::timeout(Duration::from_secs(3), owner.agent.choice_models())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            self.models.insert(account.clone(), listed);
        }
        if let Some(model) = self
            .models
            .get(&account)
            .and_then(|listed| find_model(listed, &choice.entry, owner.account.kind))
        {
            choice.model_name = model.name.clone();
        }
    }
    pub async fn next(
        &mut self,
        tried: &BTreeSet<String>,
        roster: &crate::roster::Roster,
    ) -> Option<Choice> {
        for index in 0..self.all.len() {
            if tried.contains(&self.all[index].entry.key()) {
                continue;
            }
            self.check(index, roster).await;
            if self.all[index].reason.is_none() {
                return Some(self.all[index].clone());
            }
        }
        None
    }
    pub async fn signed_out(&mut self, entry: &Entry, roster: &crate::roster::Roster) -> bool {
        let Some(provider) = crate::accounts::Provider::of_model(&entry.provider) else {
            return false;
        };
        let Some(owner) = roster.find(&provider) else {
            return false;
        };
        let out = tokio::time::timeout(Duration::from_secs(10), owner.status(true))
            .await
            .ok()
            .and_then(Result::ok)
            .is_some_and(|status| !status.signed_in);
        if out {
            self.accounts.insert(provider.to_string(), false);
            for choice in &mut self.all {
                if choice.reason.is_none()
                    && crate::accounts::Provider::of_model(&choice.entry.provider).as_ref()
                        == Some(&provider)
                {
                    choice.reason = Some(Unavailable::SignedOut);
                }
            }
        }
        out
    }
    // Another conversation can learn or clear a limit while an attempt is under way.
    // Reconcile the persisted limits before the next choice, retaining lazy catalog reads.
    pub fn refresh_limits(&mut self, limits: Vec<Limit>) {
        self.limits = limits;
        for index in 0..self.all.len() {
            let held = self.held(&self.all[index].entry).cloned();
            let reason = &mut self.all[index].reason;
            if let Some(held) = held {
                *reason = Some(Unavailable::Held(held));
            } else if matches!(reason, Some(Unavailable::Held(_))) {
                *reason = None;
            }
        }
    }
    pub fn held(&self, entry: &Entry) -> Option<&Limit> {
        let key = entry.key();
        let now = crate::turn_projection::now() as i64;
        self.limits
            .iter()
            .find(|limit| limit.until > now && (limit.key == entry.provider || limit.key == key))
    }
    pub fn held_keys(&self) -> Vec<String> {
        self.all
            .iter()
            .filter(|choice| self.held(&choice.entry).is_some())
            .map(|choice| choice.entry.key())
            .collect()
    }
    pub fn hold(&mut self, entry: &Entry, limit: &crate::session::Limit) -> Limit {
        let now = crate::turn_projection::now();
        let known = limit.resets_at.filter(|at| *at > now);
        let scope = match limit.scope {
            crate::session::LimitScope::Provider => Scope::Provider,
            crate::session::LimitScope::Model => Scope::Model,
        };
        let key = match scope {
            Scope::Provider => entry.provider.clone(),
            Scope::Model => entry.key(),
        };
        let hold = Limit {
            key,
            until: known.unwrap_or(now + if limit.brief { 3 * 60_000 } else { 30 * 60_000 }) as i64,
            scope,
            known: known.is_some(),
        };
        let mut limits = std::mem::take(&mut self.limits);
        limits.retain(|previous| previous.key != hold.key);
        limits.push(hold.clone());
        self.refresh_limits(limits);
        hold
    }
}

pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn clean_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "Custom Auto".into()
    } else {
        let mut count = 0;
        trimmed
            .chars()
            .take_while(|c| {
                count += c.len_utf16();
                count <= 60
            })
            .collect()
    }
}
pub fn clean_entries(given: &Value) -> Vec<Entry> {
    fold(
        given
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| serde_json::from_value::<Entry>(v.clone()).ok())
            .map(|mut e| {
                if e.variant.as_deref() == Some("") {
                    e.variant = None;
                }
                e
            })
            .collect(),
        |_| None,
    )
}
pub fn fold(entries: Vec<Entry>, alias: impl Fn(&Entry) -> Option<String>) -> Vec<Entry> {
    let mut seen = BTreeSet::new();
    entries
        .into_iter()
        .filter(|e| e.provider != "auto")
        .filter_map(|mut e| {
            if let Some(id) = alias(&e) {
                e.model = id;
            }
            seen.insert(e.clone()).then_some(e)
        })
        .collect()
}
