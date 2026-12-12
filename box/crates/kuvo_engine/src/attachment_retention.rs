//! A deleted conversation's files go only after the coding agents can account for them.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
};

use serde_json::Value;

use crate::{Engine, attachments::session_folder};

pub type AttachmentRead<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

pub struct AttachmentConversation {
    pub id: String,
    pub ancestors: Vec<String>,
}

/// The coding-agent runtime supplies its own complete roster and transcripts.
/// Move protection is read at deletion as well as during inventory.
pub trait AttachmentSource: Send + Sync {
    fn conversations(&self) -> AttachmentRead<'_, Vec<AttachmentConversation>>;
    fn transcript<'a>(&'a self, session: &'a str) -> AttachmentRead<'a, Vec<Value>>;
    fn protected(&self, session: &str) -> bool;
}

#[derive(Default)]
struct Owners {
    ancestors: Vec<String>,
}

pub(crate) async fn sweep(
    engine: &Engine,
    source: &dyn AttachmentSource,
    deleted: Option<&str>,
) -> io::Result<()> {
    let attachments = engine.home.join("attachments");
    let mut candidates = BTreeSet::new();
    // Deleting a branch can release its ancestors' files as well as its own, and
    // deleting a parent can remove more than one conversation. Reconsider local
    // retained folders; the old Mac app's folder is only swept for the named ID.
    if let Some(session) = deleted
        && session_folder(session)
    {
        candidates.insert(session.to_owned());
    }
    match tokio::fs::read_dir(&attachments).await {
        Ok(mut entries) => {
            while let Some(entry) = entries.next_entry().await? {
                if let Ok(session) = entry.file_name().into_string()
                    && session_folder(&session)
                {
                    candidates.insert(session);
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if candidates.is_empty() {
        return Ok(());
    }
    let inventory = inventory(source).await?;
    candidates.retain(|session| !inventory.contains_key(session) && !source.protected(session));
    if candidates.is_empty() {
        return Ok(());
    }
    let referenced = shown(source, &inventory, &candidates).await?;
    for session in candidates.difference(&referenced) {
        if !source.protected(session) {
            remove(&attachments, session).await?;
            if deleted == Some(session.as_str())
                // COMPAT(2027-03-11): Include attachments saved under the former Mac app home. Goes when supported upgrades, restores and rollbacks no longer need the old records.
                && let Some(root) = &engine.legacy_attachments
            {
                remove(root, session).await?;
            }
        }
    }
    Ok(())
}

async fn inventory(source: &dyn AttachmentSource) -> io::Result<BTreeMap<String, Owners>> {
    let mut sessions = BTreeMap::<String, Owners>::new();
    for agent in source.conversations().await? {
        let row = sessions.entry(agent.id).or_default();
        row.ancestors.extend(agent.ancestors);
    }
    Ok(sessions)
}

fn leads_back(id: &str, inventory: &BTreeMap<String, Owners>) -> bool {
    let mut seen = BTreeSet::from([id]);
    let mut rest = inventory[id]
        .ancestors
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    while let Some(ancestor) = rest.pop() {
        if !seen.insert(ancestor) {
            continue;
        }
        let Some(above) = inventory.get(ancestor) else {
            return true;
        };
        rest.extend(above.ancestors.iter().map(String::as_str));
    }
    false
}

async fn shown(
    source: &dyn AttachmentSource,
    inventory: &BTreeMap<String, Owners>,
    candidates: &BTreeSet<String>,
) -> io::Result<BTreeSet<String>> {
    let mut retain = BTreeSet::new();
    for id in inventory.keys().filter(|id| leads_back(id, inventory)) {
        let messages = source.transcript(id).await?;
        for row in &messages {
            find_references(row, candidates, &mut retain);
        }
    }
    Ok(retain)
}

fn find_references(value: &Value, candidates: &BTreeSet<String>, retain: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => find_text(text, candidates, retain),
        Value::Array(items) => {
            for item in items {
                find_references(item, candidates, retain);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                find_text(key, candidates, retain);
                find_references(item, candidates, retain);
            }
        }
        _ => {}
    }
}

fn find_text(text: &str, candidates: &BTreeSet<String>, retain: &mut BTreeSet<String>) {
    let mut text = text.replace('\\', "/");
    text.make_ascii_lowercase();
    for file in candidates {
        if text.contains(&format!("attachments/{}/", file.to_ascii_lowercase())) {
            retain.insert(file.clone());
        }
    }
}

async fn remove(root: &Path, session: &str) -> io::Result<()> {
    match tokio::fs::remove_dir_all(root.join(session)).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

impl Engine {
    /// A missing coding-agent source leaves deleted files in place until both runtimes can speak.
    pub fn with_attachment_source(
        mut self,
        source: std::sync::Arc<dyn AttachmentSource>,
        legacy_attachments: Option<PathBuf>,
    ) -> Self {
        self.attachment_source = Some(source);
        self.legacy_attachments = legacy_attachments;
        self
    }

    /// A deletion has already committed; failures keep the attachments for the
    /// next successful reconciliation rather than failing the conversation deletion.
    pub(crate) async fn deleted_attachments(&self, session: &str) {
        if let Some(source) = &self.attachment_source {
            let _turn = self.turn("attachment-retention").await;
            if let Err(error) = sweep(self, source.as_ref(), Some(session)).await {
                eprintln!("Kuvo could not release conversation attachments: {error}");
            }
        }
    }

    /// Reconcile retained files when a runtime's inventory becomes available.
    pub async fn reconcile_attachments(&self) -> io::Result<()> {
        if let Some(source) = &self.attachment_source {
            let _turn = self.turn("attachment-retention").await;
            // Startup tests hold only this reader. Several tasks can read the same transcript.
            if cfg!(debug_assertions) && std::env::var_os("KUVO_TEST_HOLD_SWEEP").is_some() {
                tokio::fs::read(self.home.join("run/sweep.pipe")).await?;
            }
            sweep(self, source.as_ref(), None).await?;
        }
        Ok(())
    }
}
