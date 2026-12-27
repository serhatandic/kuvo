//! What the coding agents tell their clients (`kuvo/agents/api/event`): their accounts, programs
//! and updates changed. One broadcast for every agent; their conversations' turns join it where
//! the feed is served.

use std::{collections::BTreeMap, sync::{Arc, Mutex}};
use serde_json::Value;
use tokio::sync::broadcast;

/// An event in the engine's words: `integration.updated`, `model.updated`, …
#[derive(Clone, Debug, PartialEq)]
pub struct FeedEvent {
    pub kind: String,
    pub data: Value,
    /// The folder of the conversation it's about, where there is one.
    pub directory: Option<String>,
}

#[derive(Clone)]
pub struct Feed(
    broadcast::Sender<FeedEvent>,
    tokio::sync::watch::Sender<()>,
    // Local only. A watch can combine several accounts into one wake.
    Arc<Mutex<BTreeMap<String, u64>>>,
);

impl Default for Feed {
    fn default() -> Self {
        // (Subagents' words stream here too, piece by piece.)
        Self(broadcast::channel(1024).0, tokio::sync::watch::Sender::new(()), Default::default())
    }
}

impl Feed {
    pub fn emit(&self, kind: &str, data: Value) {
        self.emit_from(kind, data, None);
    }

    /// One about a conversation, in `directory`.
    pub fn emit_from(&self, kind: &str, data: Value, directory: Option<String>) {
        let _ = self.0.send(FeedEvent {
            kind: kind.to_owned(),
            data,
            directory,
        });
    }

    /// An account's sign-in, name or place on this computer changed.
    pub(crate) fn account_changed(&self, provider: &crate::accounts::Provider) {
        self.1.send_replace(());
        self.emit(
            "kuvo.agent.account.changed",
            serde_json::json!({"integrationID": provider.to_string()}),
        );
    }

    /// An account changed from a client (added, renamed, removed, a key given, signed out), told
    /// to clients in the engine's words: they read their accounts again, and with `models`, the
    /// models they can pick.
    pub(crate) fn tell_clients(&self, provider: &crate::accounts::Provider, models: bool) {
        self.emit("integration.updated", serde_json::json!({"integrationID": provider.to_string()}));
        if models {
            self.emit("model.updated", serde_json::json!({}));
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<FeedEvent> {
        self.0.subscribe()
    }

    pub(crate) fn returned(&self, provider: &crate::accounts::Provider, since: u64) {
        self.2.lock().unwrap().insert(provider.to_string(), since);
    }

    pub fn take_returns(&self) -> BTreeMap<String, u64> {
        std::mem::take(&mut self.2.lock().unwrap())
    }

    pub fn account_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.1.subscribe()
    }
}
