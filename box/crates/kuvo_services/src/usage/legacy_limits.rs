//! COMPAT(2027-03-11): Read the old provider-keyed limits cache. Goes when supported upgrades, restores and rollbacks no longer need the old records.
//! Import only the reading belonging to a confirmed maker identity. Old sign-in
//! fingerprints are not reinterpreted as live credentials, and old process state
//! cannot enter the new reader's acceptance/projection evidence.
use super::{
    limits::Account,
    plan_facts::Facts,
    readings::{NoticeState, Trail, Window},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};
#[derive(Default, Deserialize)]
pub struct Cache {
    #[serde(default)]
    accounts: BTreeMap<String, Value>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Legacy {
    identity: Option<String>,
    #[serde(default)]
    windows: Vec<Window>,
    #[serde(default)]
    notice_state: BTreeMap<String, NoticeState>,
    #[serde(flatten)]
    facts: Facts,
}
impl Cache {
    pub fn load(home: &Path) -> Self {
        kuvo_store::files::text_of(&home.join("agents/limits.json"))
            .and_then(|data| serde_json::from_str(&data).ok())
            .unwrap_or_default()
    }
    pub fn import(
        &mut self,
        account: &Account,
        now: u64,
    ) -> Option<(Facts, BTreeMap<String, Trail>, Vec<String>)> {
        let identity = account.identity.as_ref()?;
        let old: Legacy = serde_json::from_value(self.accounts.remove(&account.provider)?).ok()?;
        if old.identity.as_ref() != Some(identity) {
            return None;
        }
        let mut trails = BTreeMap::new();
        let mut order = vec![];
        for window in old.windows {
            if window.read > now + 60_000 || window.read < now.saturating_sub(366 * 86_400_000) {
                continue;
            }
            let Some(mut trail) = Trail::new(window) else {
                continue;
            };
            if let Some(state) = old.notice_state.get(&trail.current.id) {
                trail.take_notice_state(state);
            }
            if !order.contains(&trail.current.id) {
                order.push(trail.current.id.clone());
            }
            trails.insert(trail.current.id.clone(), trail);
        }
        if trails.is_empty() && old.facts.extras.is_empty() && old.facts.balance.is_none() {
            return None;
        }
        Some((old.facts, trails, order))
    }
}
