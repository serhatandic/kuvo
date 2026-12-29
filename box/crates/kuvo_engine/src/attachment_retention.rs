//! A deleted conversation's files go only after the coding agents can account for them.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
};

use kuvo_store::attachment_changes;
use serde_json::Value;

use crate::{Engine, attachment_uses::{Uses, named}, attachments::session_folder};

/// Where a deleted conversation's files go on their way out.
const TRASH: &str = ".sweep-";
const TRIES: usize = 5;

/// At most one task waits behind a sweep, even while a long write is settling.
#[derive(Default)]
pub(crate) struct Pending {
    deleted: BTreeSet<String>,
    queued: bool,
}

pub type AttachmentRead<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;
pub type AttachmentVisitor = Box<dyn FnMut(&[Value]) + Send + 'static>;

/// The coding-agent runtime supplies its own complete roster and transcripts.
/// Move protection is read at deletion as well as during inventory.
pub trait AttachmentSource: Send + Sync {
    /// Every conversation here, with a stamp that changes whenever its transcript does. None: it's
    /// being written now, or that can't be told.
    fn conversations(&self) -> AttachmentRead<'_, BTreeMap<String, Option<String>>>;
    fn transcript<'a>(
        &'a self,
        session: &'a str,
        visit: AttachmentVisitor,
    ) -> AttachmentRead<'a, ()>;
    fn protected(&self, session: &str) -> bool;
}

/// Lets go of the files of conversations that aren't here any more and no other names. `deleted`:
/// those deleted just now.
async fn sweep(
    engine: &Engine,
    source: &dyn AttachmentSource,
    deleted: &BTreeSet<String>,
) -> io::Result<()> {
    let attachments = engine.home.join("attachments");
    let mut candidates = BTreeSet::new();
    // Deleting a branch can release its ancestors' files as well as its own, and
    // deleting a parent can remove more than one conversation. Reconsider local
    // retained folders; the old Mac app's folder is only swept for the named IDs.
    if let Some(root) = &engine.legacy_attachments {
        for session in deleted.iter().filter(|session| session_folder(session)) {
            if root.join(session).try_exists()? {
                candidates.insert(session.clone());
            }
        }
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
    // Retry a racing change: the next look reads only what changed. Under sustained writes leave
    // the files for the next sweep.
    for attempt in 0..TRIES {
        if candidates.is_empty() {
            return Ok(());
        }
        // One slow publication must not use every retry. After it settles,
        // take a fresh inventory before considering any more removals.
        if attempt != 0 {
            attachment_changes::wait_for_writers().await;
        }
        let before = attachment_changes::revision();
        let inventory = source.conversations().await?;
        candidates.retain(|id| !inventory.contains_key(id) && !source.protected(id));
        if candidates.is_empty() {
            return Ok(());
        }
        // Copied paths can also appear outside a branch's recorded lineage.
        let home = engine.home.clone();
        let mut names = tokio::task::spawn_blocking(move || {
            let mut names = BTreeSet::new();
            attachment_changes::saved_payloads(&home, |text| named(text, &mut names))?;
            io::Result::Ok(names)
        })
        .await??;
        names.extend(named_in_transcripts(engine, source, &inventory).await?);
        candidates.retain(|session| !names.contains(&session.to_ascii_lowercase()));

        let mut changed = false;
        for session in &candidates {
            let detached = attachment_changes::if_unchanged(before, || -> io::Result<_> {
                if source.protected(session) {
                    return Ok(Vec::new());
                }
                let mut removed = Vec::new();
                detach(&attachments, session, &mut removed)?;
                if deleted.contains(session)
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
            return Ok(());
        }
    }
    Err(io::Error::other("the conversations kept changing"))
}

/// Whose files the conversations of `inventory` name. Each that changed since it was read is read
/// again, and one that can't be stops it. What's read is kept at once, so a restart goes on.
async fn named_in_transcripts(engine: &Engine, source: &dyn AttachmentSource, inventory: &BTreeMap<String, Option<String>>) -> io::Result<BTreeSet<String>> {
    let (uses, mut kept) = Uses::open(&engine.home)?;
    let mut names = BTreeSet::new();
    for (session, stamp) in inventory {
        let read = kept.remove(session);
        if let Some((_, named)) = read.filter(|(at, _)| Some(at) == stamp.as_ref()) {
            names.extend(named);
            continue;
        }
        // (In bounded batches: one may be larger than memory allows as a whole.)
        let found = Arc::new(Mutex::new(BTreeSet::new()));
        let into = found.clone();
        source
            .transcript(session, Box::new(move |rows| {
                let mut found = into.lock().expect("attachment references");
                rows.iter().for_each(|row| find_references(row, &mut found));
            }))
            .await?;
        let found = std::mem::take(&mut *found.lock().expect("attachment references"));
        if let Some(stamp) = stamp {
            uses.keep(session, stamp, &found)?;
        }
        names.extend(found);
    }
    // (What's left isn't here any more.)
    kept.keys().try_for_each(|session| uses.forget(session))?;
    Ok(names)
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

fn find_references(value: &Value, names: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => named(text, names),
        Value::Array(items) => items.iter().for_each(|item| find_references(item, names)),
        Value::Object(fields) => {
            for (key, item) in fields {
                named(key, names);
                find_references(item, names);
            }
        }
        _ => {}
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

    /// Lets go of a deleted conversation's files, after the deletion was answered. Several deleted
    /// at once go together, and a failure keeps the files for the next sweep.
    pub(crate) fn deleted_attachments(&self, session: &str) {
        let Some(source) = self.attachment_source.clone() else { return };
        {
            let mut pending = self.deleted_now.lock().expect("deleted conversations");
            pending.deleted.insert(session.to_owned());
            if pending.queued { return; }
            pending.queued = true;
        }
        let engine = self.clone();
        tokio::spawn(async move {
            let _turn = engine.turn("attachment-retention").await;
            let deleted = {
                let mut pending = engine.deleted_now.lock().expect("deleted conversations");
                pending.queued = false;
                std::mem::take(&mut pending.deleted)
            };
            if let Err(error) = sweep(&engine, source.as_ref(), &deleted).await {
                eprintln!("Kuvo could not release conversation attachments: {error}");
                engine.deleted_now.lock().expect("deleted conversations").deleted.extend(deleted);
            }
        });
    }

    /// Reconcile retained files when a runtime's inventory becomes available.
    pub async fn reconcile_attachments(&self) -> io::Result<()> {
        if let Some(source) = &self.attachment_source {
            let _turn = self.turn("attachment-retention").await;
            // Startup tests hold only this reader. Several tasks can read the same transcript.
            if cfg!(debug_assertions) && std::env::var_os("KUVO_TEST_HOLD_SWEEP").is_some() {
                tokio::fs::read(self.home.join("run/sweep.pipe")).await?;
            }
            sweep(self, source.as_ref(), &BTreeSet::new()).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "attachment_retention_tests.rs"]
mod tests;
