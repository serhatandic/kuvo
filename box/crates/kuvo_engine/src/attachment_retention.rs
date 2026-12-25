//! A deleted conversation's files go only after the coding agents can account for them.

use std::{
    collections::BTreeSet,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
};

use kuvo_store::attachment_changes;
use serde_json::Value;

use crate::{Engine, attachments::session_folder};

/// Where a deleted conversation's files go on their way out.
const TRASH: &str = ".sweep-";

pub type AttachmentRead<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;
pub type AttachmentVisitor = Box<dyn FnMut(&[Value]) + Send + 'static>;

/// The coding-agent runtime supplies its own complete roster and transcripts.
/// Move protection is read at deletion as well as during inventory.
pub trait AttachmentSource: Send + Sync {
    fn conversations(&self) -> AttachmentRead<'_, BTreeSet<String>>;
    fn transcript<'a>(
        &'a self,
        session: &'a str,
        visit: AttachmentVisitor,
    ) -> AttachmentRead<'a, ()>;
    fn protected(&self, session: &str) -> bool;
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
        && let Some(root) = &engine.legacy_attachments
        && root.join(session).try_exists()?
    {
        candidates.insert(session.to_owned());
    }
    match tokio::fs::read_dir(&attachments).await {
        Ok(mut entries) => {
            while let Some(entry) = entries.next_entry().await? {
                let Ok(name) = entry.file_name().into_string() else { continue };
                if session_folder(&name) {
                    candidates.insert(name);
                } else if name.starts_with(TRASH) {
                    // (A removal that was cut off.)
                    let _ = tokio::fs::remove_dir_all(entry.path()).await;
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    if candidates.is_empty() {
        return Ok(());
    }
    // Retry a racing change once. Under sustained writes leave the files for
    // the next sweep rather than holding up a deletion or a new turn.
    for _ in 0..2 {
        let before = attachment_changes::revision();
        let inventory = source.conversations().await?;
        candidates.retain(|id| !inventory.contains(id) && !source.protected(id));
        if candidates.is_empty() {
            return Ok(());
        }
        // Copied paths can also appear outside a branch's recorded lineage.
        let home = engine.home.clone();
        let pending = candidates.clone();
        let referenced = tokio::task::spawn_blocking(move || {
            let mut retained = BTreeSet::new();
            attachment_changes::saved_payloads(&home, |text| {
                find_text(text, &pending, &mut retained);
            })?;
            Ok::<_, io::Error>(retained)
        })
        .await??;
        if referenced.len() == candidates.len() {
            return Ok(());
        }
        // Transcripts may be larger than memory allows as a whole. Read them in
        // bounded batches, still stopping on any unreadable data.
        let found = std::sync::Arc::new(std::sync::Mutex::new(referenced));
        for id in inventory {
            let retain = std::sync::Arc::clone(&found);
            let pending = candidates.clone();
            source
                .transcript(
                    &id,
                    Box::new(move |rows: &[Value]| {
                        let mut retain = retain.lock().expect("attachment references");
                        for row in rows {
                            find_references(row, &pending, &mut retain);
                        }
                    }),
                )
                .await?;
            if found.lock().expect("attachment references").len() == candidates.len() {
                break;
            }
        }
        let referenced = std::sync::Arc::try_unwrap(found)
            .map(|found| found.into_inner().expect("attachment references"))
            .unwrap_or_else(|found| {
                found.lock().expect("attachment references").clone()
            });
        if referenced.len() == candidates.len() {
            return Ok(());
        }
        let mut changed = false;
        for session in candidates.difference(&referenced) {
            let detached = attachment_changes::if_unchanged(before, || -> io::Result<_> {
                if source.protected(session) {
                    return Ok(Vec::new());
                }
                let mut removed = Vec::new();
                detach(&attachments, session, &mut removed)?;
                if deleted == Some(session.as_str())
                    // COMPAT(2027-03-11): Include attachments saved under the former Mac app home. Goes when supported upgrades, restores and rollbacks no longer need the old records.
                    && let Some(root) = &engine.legacy_attachments
                {
                    detach(root, session, &mut removed)?;
                }
                Ok(removed)
            });
            let Some(removed) = detached else {
                changed = true;
                break;
            };
            for folder in removed? {
                tokio::task::spawn_blocking(move || folder.close()).await??;
            }
        }
        if !changed {
            break;
        }
    }
    Ok(())
}

// Rename while the revision is pinned. Even a blocking removal that outlives
// shutdown can now only reach this private directory, never a reused live path.
fn detach(root: &Path, session: &str, removed: &mut Vec<tempfile::TempDir>) -> io::Result<()> {
    let path = root.join(session);
    if !path.try_exists()? {
        return Ok(());
    }
    let trash = tempfile::Builder::new()
        .prefix(TRASH)
        .tempdir_in(root)?;
    std::fs::rename(path, trash.path().join(session))?;
    removed.push(trash);
    Ok(())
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
    let decoded = percent_encoding::percent_decode_str(text).decode_utf8_lossy();
    let mut text = decoded.replace('\\', "/");
    text.make_ascii_lowercase();
    let text = text.replace("//", "/");
    for file in candidates {
        if text.contains(&format!("attachments/{}/", file.to_ascii_lowercase())) {
            retain.insert(file.clone());
        }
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

    /// What reads every conversation here, whole or not at all.
    pub fn attachment_source(&self) -> Option<std::sync::Arc<dyn AttachmentSource>> { self.attachment_source.clone() }

    /// Whether the conversation is on another of the person's computers, or that can't be told.
    pub async fn may_be_elsewhere(&self, session: &str) -> bool {
        !crate::session_move::action_state(self, session).await.is_ok_and(|now| !now.held && now.elsewhere.is_none())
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
