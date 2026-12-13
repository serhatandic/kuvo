//! The native conversations a coding agent had for this one before it started fresh (its own
//! couldn't be resumed, was too costly to go on with, or an edit left nothing to go back to).
//! Their IDs are kept beside the slots, each with the slot (agent and account) that held it, so
//! deleting the conversation finds them and no other conversation's deletion takes one still named
//! here. Only a record made on this computer says so: a move or a restore leaves it behind.

use super::{SessionStore, native_delete::identity, read_agent};
use crate::accounts::{AgentKind, Provider};
use serde_json::{Map, Value, json};
use std::io;

/// In `agent.json`: `[{"provider": "codex-cli@work", "id": "<native ID>"}]`, oldest first.
/// (`kuvo_setup`'s recovery names it too.)
pub(super) const KEY: &str = "earlierThreads";

/// What each slot names now. A slot of no coding agent we know for certain is left out.
pub(super) fn held(agent: &Map<String, Value>) -> Vec<(String, String)> {
    agent
        .get("threads")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(slot, value)| {
            let provider = Provider::parse(slot)?;
            let native = identity(provider.kind, value.get("state")?.as_object()?)?;
            (!native.is_empty()).then(|| (slot.clone(), native.to_owned()))
        })
        .collect()
}

/// Keep the IDs of `before` (as `held` gave them) that the slots no longer name, and let go of
/// any they name again. A list of an unknown shape is left as it is.
pub(super) fn keep(agent: &mut Map<String, Value>, before: Vec<(String, String)>) {
    let now = held(agent);
    let same = |a: &(String, String), provider: &str, id: &str| {
        a.0 == provider && a.1.eq_ignore_ascii_case(id)
    };
    let replaced: Vec<_> = before
        .into_iter()
        .filter(|(provider, id)| !now.iter().any(|held| same(held, provider, id)))
        .collect();
    if replaced.is_empty() && !agent.contains_key(KEY) {
        return;
    }
    let Some(kept) = agent
        .entry(KEY)
        .or_insert_with(|| json!([]))
        .as_array_mut()
    else {
        return;
    };
    let names = |entry: &Value, thread: &(String, String)| {
        entry["provider"]
            .as_str()
            .zip(entry["id"].as_str())
            .is_some_and(|(provider, id)| same(thread, provider, id))
    };
    kept.retain(|entry| !now.iter().any(|thread| names(entry, thread)));
    for thread in replaced {
        if !kept.iter().any(|entry| names(entry, &thread)) {
            kept.push(json!({"provider": thread.0, "id": thread.1}));
        }
    }
    if kept.is_empty() {
        agent.shift_remove(KEY);
    }
}

/// Each entry's slot and native ID, as written. An unreadable list is an error, never an empty one.
fn entries(agent: &Map<String, Value>) -> io::Result<Vec<(&str, &str)>> {
    let unreadable = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "The earlier native conversations are unreadable.",
        )
    };
    let Some(kept) = agent.get(KEY) else {
        return Ok(Vec::new());
    };
    kept.as_array()
        .ok_or_else(unreadable)?
        .iter()
        .map(|entry| {
            entry["provider"]
                .as_str()
                .zip(entry["id"].as_str())
                .ok_or_else(unreadable)
        })
        .collect()
}

/// The earlier ones, each with the agent and account that held it. One whose agent or account
/// isn't known here is none of ours to look for.
pub(super) fn threads(agent: &Map<String, Value>) -> io::Result<Vec<(Provider, String)>> {
    Ok(entries(agent)?
        .into_iter()
        .filter_map(|(provider, id)| Some((Provider::parse(provider)?, id.to_owned())))
        .collect())
}

/// Whether an earlier one is `kind`'s `native`. One with the same ID whose agent or account isn't
/// known here may be, so it counts too.
pub(super) fn claims(agent: &Map<String, Value>, kind: AgentKind, native: &str) -> io::Result<bool> {
    Ok(entries(agent)?.into_iter().any(|(provider, id)| {
        id.eq_ignore_ascii_case(native)
            && Provider::parse(provider).is_none_or(|provider| provider.kind == kind)
    }))
}

impl SessionStore {
    /// OpenCode's earlier conversations that only `id` names. OpenCode keeps them all in one
    /// database, where another conversation here may be one of them under its own ID (a subagent's,
    /// an older one taken in): that one isn't `id`'s to let go.
    pub(crate) async fn earlier_opencode(&self, id: &str) -> io::Result<Vec<String>> {
        let Some(folder) = self.folder(id) else {
            return Ok(Vec::new());
        };
        let earlier =
            tokio::task::spawn_blocking(move || threads(&read_agent(&folder)?)).await??;
        let mut own = Vec::new();
        for (provider, native) in earlier {
            if provider.kind != AgentKind::OpenCode {
                continue;
            }
            if self.native_id_is_shared(id, AgentKind::OpenCode, &native).await?
                || (native != id && self.read(&native).await?.is_some())
            {
                eprintln!("Keeping an earlier OpenCode conversation of {id}: another one uses it");
                continue;
            }
            own.push(native);
        }
        Ok(own)
    }
}

#[cfg(test)]
#[path = "native_earlier_tests.rs"]
mod tests;
