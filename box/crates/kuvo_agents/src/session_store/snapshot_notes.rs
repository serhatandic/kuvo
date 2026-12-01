//! Snapshot marks live in agent.json beside native conversation slots; the
//! trees and ignored paths live in the shared repository's own object store.

use super::{SessionStore, TRANSCRIPT, open_transcript, read_agent, write_messages};
use kuvo_store::{files, sqlite};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct Note {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
}

// Once committing Undo has published the native cut plan, Redo must not
// restore files in the middle of that forward-only recovery.
fn committing_revert(header: &Map<String, Value>, agent: &Map<String, Value>) -> bool {
    header
        .get("revert")
        .and_then(|value| value["messageID"].as_str())
        .is_some_and(|cut| agent.get("revertCommit").and_then(Value::as_str) == Some(cut))
}

const UNDO_WARNING: &str = "Files from before this message are no longer kept (Undo keeps 7 days). You can still take the conversation back to here; your files stay as they are now.";
const INCOMPLETE_WARNING: &str = "Kuvo couldn't keep what the files were around one of these messages. You can still take the conversation back to here; your files stay as they are now.";

pub(super) fn notes(agent: &Map<String, Value>) -> BTreeMap<String, Note> {
    agent
        .get("snapshots")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(id, value)| {
            if let Some(before) = value.as_str() {
                return Some((
                    id.clone(),
                    Note {
                        before: Some(before.into()),
                        failed: true,
                        ..Note::default()
                    },
                ));
            }
            serde_json::from_value(value.clone())
                .ok()
                .map(|note| (id.clone(), note))
        })
        .collect()
}

/// The turn owns its marks, shared with its steering task. Closing and accepting serialize
/// with one another: a late steer cannot publish an unfinished mark after the turn's last tree.
#[derive(Clone)]
pub(crate) struct TurnSnapshots(std::sync::Arc<tokio::sync::Mutex<Option<Vec<String>>>>);
impl TurnSnapshots {
    pub fn new(messages: Vec<String>) -> Self {
        Self(std::sync::Arc::new(tokio::sync::Mutex::new(Some(messages))))
    }
    pub async fn accepted(
        &self,
        store: &SessionStore,
        id: &str,
        message: &str,
        note: Note,
    ) -> io::Result<()> {
        if note.before.is_none() && !note.failed {
            return Ok(());
        }
        let mut registered = self.0.lock().await;
        let Some(messages) = registered.as_mut() else {
            return Ok(());
        };
        store.keep_snapshot(id, message, note).await?;
        messages.push(message.into());
        Ok(())
    }
    pub async fn finish(&self, store: &SessionStore, id: &str) -> io::Result<()> {
        let messages = self.0.lock().await.take().unwrap_or_default();
        store.snapshot_finish(id, messages).await
    }
}

impl SessionStore {
    pub(super) async fn snapshot_agent(&self, id: &str) -> io::Result<Map<String, Value>> {
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        tokio::task::spawn_blocking(move || read_agent(&folder)).await?
    }

    async fn snapshot_edit(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Map<String, Value>) + Send + 'static,
    ) -> io::Result<()> {
        let saved = self
            .mutate_existing(id, move |folder| {
                let mut agent = read_agent(folder)?;
                edit(&mut agent);
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)
            })
            .await?;
        if saved {
            Ok(())
        } else {
            Err(ErrorKind::NotFound.into())
        }
    }

    /// Capture a message's before tree. The steered path doesn't publish it until the agent
    /// accepts the message; the turn-start path notes a failed capture for Undo as well.
    pub(crate) async fn snapshot_before(&self, directory: &Path) -> Option<Note> {
        let at = crate::turn_projection::now();
        match self.snapshots.take(directory).await {
            Ok(Some(before)) => Some(Note {
                before: Some(before),
                at: Some(at),
                ..Default::default()
            }),
            Ok(None) => None,
            Err(error) => {
                eprintln!("Kuvo could not keep repository files before a message: {error}");
                Some(Note {
                    at: Some(at),
                    failed: true,
                    ..Default::default()
                })
            }
        }
    }
    async fn keep_snapshot(&self, id: &str, message: &str, note: Note) -> io::Result<()> {
        let message = message.to_owned();
        self.snapshot_edit(id, move |agent| {
            let mut all = notes(agent);
            all.insert(message, note);
            agent.insert("snapshots".into(), json!(all));
        })
        .await
    }
    pub(crate) async fn snapshot_start(
        &self,
        id: &str,
        turn: &str,
        directory: &Path,
    ) -> io::Result<bool> {
        let Some(note) = self.snapshot_before(directory).await else {
            return Ok(false);
        };
        self.keep_snapshot(id, turn, note).await.map(|_| true)
    }
    async fn unfinished_notes(&self, id: &str) -> io::Result<Vec<(String, Note)>> {
        Ok(notes(&self.snapshot_agent(id).await?)
            .into_iter()
            .filter(|(_, note)| note.before.is_some() && note.files.is_none() && !note.failed)
            .collect())
    }
    pub(crate) async fn open_snapshots(&self, id: &str) -> io::Result<Vec<String>> {
        Ok(self
            .unfinished_notes(id)
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    /// A recently interrupted turn can be finished with a fresh after-tree. Once it has been
    /// stopped for a while, the files may be the user's own later edits, so don't capture them.
    pub(super) async fn recover_snapshots(&self, id: &str) -> io::Result<()> {
        let mut open = self.unfinished_notes(id).await?;
        if open.is_empty() {
            return Ok(());
        }
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        let recent = tokio::task::spawn_blocking(move || {
            let stamp = ["messages-v1.sqlite-wal", TRANSCRIPT, "messages.json"]
                .into_iter()
                .filter_map(|name| std::fs::metadata(folder.join(name)).ok()?.modified().ok())
                .max();
            stamp.is_some_and(|stamp| {
                std::time::SystemTime::now()
                    .duration_since(stamp)
                    .unwrap_or_default()
                    < std::time::Duration::from_secs(120)
            })
        })
        .await?;
        if recent {
            return self.finish_notes(id, open).await;
        }
        for (_, note) in &mut open {
            note.failed = true;
        }
        self.save_notes(id, open).await
    }

    /// One after tree completes the accepted message marks of this turn, not another capture
    /// for every message steered into it. All are saved before the conversation goes on.
    async fn snapshot_finish(&self, id: &str, turns: Vec<String>) -> io::Result<()> {
        if turns.is_empty() {
            return Ok(());
        }
        let open = self
            .unfinished_notes(id)
            .await?
            .into_iter()
            .filter(|(id, _)| turns.contains(id))
            .collect();
        self.finish_notes(id, open).await
    }
    async fn finish_notes(&self, id: &str, mut open: Vec<(String, Note)>) -> io::Result<()> {
        if open.is_empty() {
            return Ok(());
        }
        let directory = self
            .read(id)
            .await?
            .and_then(|header| header.directory().map(PathBuf::from))
            .ok_or(ErrorKind::NotFound)?;
        let after = self.snapshots.take(&directory).await.and_then(|after| {
            after.ok_or_else(|| io::Error::other("The repository is no longer here."))
        });
        for (_, note) in &mut open {
            let changed = match (&after, note.before.as_deref()) {
                (Ok(after), Some(before)) => {
                    self.snapshots.changed(&directory, before, after).await
                }
                _ => Err(io::Error::other("The repository is no longer here.")),
            };
            match changed {
                Ok(files) => note.files = Some(files),
                Err(error) => {
                    eprintln!("Kuvo could not keep repository files after a message: {error}");
                    note.failed = true;
                }
            }
        }
        self.save_notes(id, open).await
    }
    async fn save_notes(&self, id: &str, open: Vec<(String, Note)>) -> io::Result<()> {
        self.snapshot_edit(id, move |agent| {
            let mut all = notes(agent);
            all.extend(open);
            agent.insert("snapshots".into(), json!(all));
        })
        .await
    }

    /// All rows starting at the requested user message, in their saved order.
    /// The SQLite path reads only the IDs; no tool outputs or pictures.
    async fn after_user(
        &self,
        id: &str,
        message: &str,
    ) -> io::Result<(Vec<String>, Option<u64>, Vec<String>)> {
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        let message = message.to_owned();
        tokio::task::spawn_blocking(move || {
            let db = folder.join(TRANSCRIPT);
            let missing = || io::Error::new(ErrorKind::NotFound, "No such message of yours.");
            if db.exists() {
                let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
                let body: String = db.query_row("SELECT body FROM message WHERE id=?1", [&message], |row| row.get(0)).map_err(|_| missing())?;
                let row: Value = serde_json::from_str(&body)?;
                if row["type"] != "user" { return Err(missing()); }
                let mut stmt = db.prepare("SELECT id, json_extract(body, '$.type') FROM message WHERE position >= (SELECT position FROM message WHERE id=?1) ORDER BY position").map_err(io::Error::other)?;
                let ids = stmt.query_map([message], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))).map_err(io::Error::other)?.collect::<Result<Vec<_>, _>>().map_err(io::Error::other)?;
                let users = ids.iter().filter(|(_, kind)| kind.as_deref() == Some("user")).map(|(id, _)| id.clone()).collect();
                Ok((ids.into_iter().map(|(id, _)| id).collect(), row["time"]["created"].as_u64(), users))
            } else {
                let bytes = files::read(&folder.join("messages.json"))?.ok_or_else(missing)?;
                let rows: Vec<Value> = serde_json::from_slice(&bytes)?;
                let start = rows.iter().position(|row| row["id"] == message && row["type"] == "user").ok_or_else(missing)?;
                let at = rows[start]["time"]["created"].as_u64();
                let users = rows.iter().skip(start).filter(|row| row["type"] == "user").filter_map(|row| row["id"].as_str().map(str::to_owned)).collect();
                Ok((rows.into_iter().skip(start).filter_map(|row| row["id"].as_str().map(str::to_owned)).collect(), at, users))
            }
        }).await?
    }

    /// Eligibility uses the same snapshot marks as the edit itself. Open marks
    /// are allowed before Stop; the interrupted turn must finalize them first.
    async fn edit_candidates(
        &self,
        id: &str,
        earliest: &str,
        allow_open: bool,
    ) -> io::Result<Option<(PathBuf, BTreeMap<String, String>)>> {
        self.prepare(id).await;
        let Some(header) = self.read(id).await? else {
            return Ok(None);
        };
        let Some(directory) = header.directory().map(PathBuf::from) else {
            return Ok(None);
        };
        if self.edit_pending(id)
            || header.parent().is_some()
            || header
                .into_fields()
                .get("revert")
                .is_some_and(|v| !v.is_null())
        {
            return Ok(None);
        }
        let (after, earliest_at, users) = self.after_user(id, earliest).await?;
        let users: BTreeSet<_> = users.into_iter().collect();
        let notes = notes(&self.snapshot_agent(id).await?);
        let cutoff = crate::snapshots::cutoff(crate::turn_projection::now());
        let mut candidates = BTreeMap::new();
        // Walk once from the newest row: a missing or unfinished mark makes
        // every earlier cut incomplete.
        for row in after.into_iter().rev() {
            let note = notes.get(&row);
            let user = users.contains(&row);
            if note.is_some_and(|note| {
                note.failed || note.before.is_none() || (!allow_open && note.files.is_none())
            }) || user && note.is_none()
            {
                break;
            }
            if user
                && let Some(note) = note
                && note.at.is_none_or(|at| at >= cutoff)
                && (row != earliest || earliest_at.is_none_or(|at| at >= cutoff))
                && let Some(tree) = &note.before
            {
                candidates.insert(row, tree.clone());
            }
        }
        Ok(Some((directory, candidates)))
    }

    pub(crate) async fn edit_available(
        &self,
        id: &str,
        message: &str,
        allow_open: bool,
    ) -> io::Result<bool> {
        let Some((directory, candidates)) = self.edit_candidates(id, message, allow_open).await?
        else {
            return Ok(false);
        };
        let Some(tree) = candidates.get(message) else {
            return Ok(false);
        };
        self.snapshots.available(&directory, tree).await
    }

    /// Derived on every transcript read, so expiration doesn't require rewriting rows.
    /// All rows on the page share the suffix scan and one Git tree-availability check.
    pub async fn mark_editable(&self, id: &str, rows: &mut [Value], order: super::MessageOrder) {
        for row in rows.iter_mut().filter(|row| row["type"] == "user") {
            row["canEdit"] = json!(false);
        }
        let earliest = match order {
            super::MessageOrder::OldestFirst => rows.iter().find(|row| row["type"] == "user"),
            super::MessageOrder::NewestFirst => rows.iter().rev().find(|row| row["type"] == "user"),
        }
        .and_then(|row| row["id"].as_str());
        let Some(earliest) = earliest else {
            return;
        };
        let Ok(Some((directory, candidates))) = self.edit_candidates(id, earliest, true).await
        else {
            return;
        };
        let trees: BTreeSet<String> = rows
            .iter()
            .filter_map(|row| {
                row["id"]
                    .as_str()
                    .and_then(|id| candidates.get(id))
                    .cloned()
            })
            .collect();
        let Ok(available) = self.snapshots.available_trees(&directory, &trees).await else {
            return;
        };
        let cutoff = crate::snapshots::cutoff(crate::turn_projection::now());
        for row in rows.iter_mut().filter(|row| row["type"] == "user") {
            row["canEdit"] = json!(
                row["time"]["created"]
                    .as_u64()
                    .is_none_or(|at| at >= cutoff)
                    && row["id"]
                        .as_str()
                        .and_then(|id| candidates.get(id))
                        .is_some_and(|tree| available.contains(tree))
            );
        }
    }

    /// Read-only preflight for a single user message. Stage repeats this check
    /// on the owning conversation's line, rather than trusting client state.
    pub(crate) async fn revert_status(&self, id: &str, message: &str) -> io::Result<Value> {
        self.prepare(id).await;
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?;
        let directory = PathBuf::from(header.directory().ok_or(ErrorKind::NotFound)?);
        let (after, at, _) = self.after_user(id, message).await?;
        let agent = self.snapshot_agent(id).await?;
        let notes = notes(&agent);
        let mut answer = self.undo_availability(&directory, message, &after, at, &notes).await?;
        if answer["canRestoreFiles"] == true {
            let paths: BTreeSet<_> = after.iter().filter_map(|id| notes.get(id))
                .filter_map(|note| note.files.as_ref()).flatten().cloned().collect();
            answer["paths"] = json!(paths);
        }
        Ok(answer)
    }

    async fn undo_availability(
        &self,
        directory: &Path,
        message: &str,
        after: &[String],
        at: Option<u64>,
        notes: &BTreeMap<String, Note>,
    ) -> io::Result<Value> {
        let mut answer = json!({"canRestoreFiles": false, "canRestoreConversation": true});
        let expired = |at: u64| at < crate::snapshots::cutoff(crate::turn_projection::now());
        let before = notes.get(message);
        if at.is_some_and(expired)
            || before.and_then(|note| note.at).is_some_and(expired)
        {
            answer["warning"] = json!(UNDO_WARNING);
            return Ok(answer);
        }
        let Some(tree) = before.and_then(|note| note.before.as_deref()) else {
            answer["warning"] = json!(INCOMPLETE_WARNING);
            return Ok(answer);
        };
        if !self.snapshots.available(directory, tree).await? {
            answer["warning"] = json!(UNDO_WARNING);
            return Ok(answer);
        }
        // A failed/incomplete later capture is not an expired target: doing
        // only part of a file revert can undo unrelated later edits.
        if after
            .iter()
            .filter_map(|row| notes.get(row))
            .any(|note| note.failed || note.files.is_none() || note.before.is_none())
        {
            answer["warning"] = json!(INCOMPLETE_WARNING);
            return Ok(answer);
        }
        answer["canRestoreFiles"] = json!(true);
        Ok(answer)
    }

    /// Stage Undo: only files changed by the marked turns follow the transcript.
    /// The per-conversation line owns exclusion from prompting during this work.
    pub(crate) async fn stage_revert(&self, id: &str, message: &str) -> io::Result<Value> {
        self.prepare(id).await;
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?;
        let directory = PathBuf::from(header.directory().ok_or(ErrorKind::NotFound)?);
        let header = header.into_fields();
        let (after, message_at, _) = self.after_user(id, message).await?;
        let agent = self.snapshot_agent(id).await?;
        if committing_revert(&header, &agent) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "Undo is being committed.",
            ));
        }
        let notes = notes(&agent);
        let _pin = self.snapshots.pin(&directory).await?;
        let availability = self
            .undo_availability(&directory, message, &after, message_at, &notes)
            .await?;
        let can_restore = availability["canRestoreFiles"] == true;
        let mut paths = BTreeSet::new();
        for row in after {
            let Some(note) = notes.get(&row) else {
                continue;
            };
            if can_restore && let Some(files) = &note.files {
                paths.extend(files.iter().cloned());
            }
        }
        let before = notes.get(message).filter(|note| note.before.is_some());
        let paths: Vec<_> = paths.into_iter().collect();
        let mut diffs = vec![];
        if let Some(before) = before.filter(|_| can_restore && !paths.is_empty()) {
            let tree = before.before.as_deref().expect("known tree");
            let at = crate::turn_projection::now();
            let now =
                self.snapshots.take(&directory).await?.ok_or_else(|| {
                    io::Error::other("Kuvo couldn't keep the files as they are now.")
                })?;
            let prior_revert = header.get("revert").is_some_and(|value| !value.is_null());
            let saved = now.clone();
            let union = paths.clone();
            self.snapshot_edit(id, move |agent| {
                if !prior_revert {
                    agent.remove("revertNow");
                    agent.remove("revertAt");
                    agent.remove("revertFiles");
                }
                agent.entry("revertNow").or_insert(json!(saved));
                agent.entry("revertAt").or_insert(json!(at));
                let mut files: BTreeSet<String> = agent
                    .get("revertFiles")
                    .and_then(|value| serde_json::from_value(value.clone()).ok())
                    .unwrap_or_default();
                files.extend(union);
                agent.insert("revertFiles".into(), json!(files));
            })
            .await?;
            let restored = async {
                let diffs = self
                    .snapshots
                    .changes(&directory, tree, &now, &paths)
                    .await?;
                self.snapshots
                    .restore(&directory, tree, &paths, before.at)
                    .await?;
                Ok::<_, io::Error>(diffs)
            }
            .await;
            match restored {
                Ok(changes) => diffs = changes,
                Err(error) => {
                    let _ = self
                        .snapshots
                        .restore(&directory, &now, &paths, Some(at))
                        .await;
                    // Restore the earlier saved redo marks too.
                    self.snapshot_edit(id, move |saved| {
                        for key in ["revertNow", "revertAt", "revertFiles"] {
                            if let Some(value) = agent.get(key) {
                                saved.insert(key.into(), value.clone());
                            } else {
                                saved.remove(key);
                            }
                        }
                    })
                    .await?;
                    return Err(error);
                }
            }
        }
        let mut revert = availability;
        revert["messageID"] = json!(message);
        revert["files"] = json!(diffs);
        let shown = revert.clone();
        self.change_header(id, move |header| {
            header.insert("revert".into(), shown);
        })
        .await?;
        Ok(revert)
    }

    pub(crate) async fn clear_revert(&self, id: &str) -> io::Result<()> {
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?;
        let directory = PathBuf::from(header.directory().ok_or(ErrorKind::NotFound)?);
        let header = header.into_fields();
        if header.get("revert").is_none_or(Value::is_null) {
            return Ok(());
        }
        let _pin = self.snapshots.pin(&directory).await?;
        let agent = self.snapshot_agent(id).await?;
        if committing_revert(&header, &agent) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "Undo is being committed.",
            ));
        }
        if let Some(tree) = agent.get("revertNow").and_then(Value::as_str) {
            let files: Vec<String> = agent
                .get("revertFiles")
                .and_then(|value| serde_json::from_value(value.clone()).ok())
                .unwrap_or_default();
            if agent
                .get("revertAt")
                .and_then(Value::as_u64)
                .is_none_or(|at| at >= crate::snapshots::cutoff(crate::turn_projection::now()))
                && self.snapshots.available(&directory, tree).await?
            {
                self.snapshots
                    .restore(
                        &directory,
                        tree,
                        &files,
                        agent.get("revertAt").and_then(Value::as_u64),
                    )
                    .await?;
            } else {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "Files from before Undo are no longer kept (Undo keeps 7 days). Redo cannot put them back.",
                ));
            }
        }
        self.change_header(id, |header| {
            header.remove("revert");
        })
        .await?;
        self.snapshot_edit(id, |agent| {
            for key in ["revertNow", "revertAt", "revertFiles"] {
                agent.remove(key);
            }
        })
        .await
    }

    pub(crate) async fn recover_revert(
        &self,
        id: &str,
        roster: std::sync::Arc<crate::roster::Roster>,
    ) -> io::Result<()> {
        let agent = self.snapshot_agent(id).await?;
        if agent.contains_key("revertCommit") {
            let header = self
                .read(id)
                .await?
                .ok_or(ErrorKind::NotFound)?
                .into_fields();
            if committing_revert(&header, &agent) {
                self.commit_revert(id, roster).await?;
            }
        }
        Ok(())
    }

    /// Commit the cut and durably prepare native rewind before the next prompt.
    pub(crate) async fn commit_revert(
        &self,
        id: &str,
        roster: std::sync::Arc<crate::roster::Roster>,
    ) -> io::Result<Option<String>> {
        let header = self
            .read(id)
            .await?
            .ok_or(ErrorKind::NotFound)?
            .into_fields();
        let Some(cut) = header
            .get("revert")
            .and_then(|value| value["messageID"].as_str())
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        let cut_row = cut.clone();
        let session = id.to_owned();
        self.mutate_existing(id, move |folder| {
            let db = folder.join(TRANSCRIPT);
            if !db.exists() {
                write_messages(folder, vec![])?;
            }
            let mut db = open_transcript(&db)?;
            db.pragma_update(None, "synchronous", "FULL")
                .map_err(io::Error::other)?;
            let tx = db.transaction().map_err(io::Error::other)?;
            let mut agent = read_agent(folder)?;
            if agent.get("revertCommit").and_then(Value::as_str) != Some(&cut_row) {
                let rows = super::cut_rows(&tx, &cut_row)?;
                if rows.removed.is_empty() {
                    return Err(ErrorKind::NotFound.into());
                }
                let header = super::read_header(folder, &session)?.ok_or(ErrorKind::NotFound)?;
                super::cut_threads(folder, &header, &mut agent, &rows, Some(&roster))?;
                let removed = rows
                    .removed
                    .iter()
                    .filter_map(|row| row["id"].as_str())
                    .collect::<BTreeSet<_>>();
                let mut notes = notes(&agent);
                notes.retain(|id, _| !removed.contains(id.as_str()));
                agent.insert("snapshots".into(), json!(notes));
                for key in ["revertNow", "revertAt", "revertFiles"] {
                    agent.remove(key);
                }
                // The durable plan is the forward recovery record. If the
                // process stops before the SQLite commit or header write,
                // finish the same cut without planning a second rewind.
                agent.insert("revertCommit".into(), json!(cut_row));
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            tx.execute(
                "DELETE FROM message WHERE position >= (SELECT position FROM message WHERE id=?1)",
                [&cut_row],
            )
            .map_err(io::Error::other)?;
            tx.commit().map_err(io::Error::other)
        })
        .await?;
        self.change_header(id, |header| {
            header.remove("revert");
        })
        .await?;
        // The header is the completion point. A crash before removing this
        // marker is harmless; recovery only acts on a matching staged Undo.
        if let Err(error) = self
            .snapshot_edit(id, |agent| {
                agent.remove("revertCommit");
            })
            .await
        {
            eprintln!("Kuvo could not clear the completed Undo record for {id}: {error}");
        }
        Ok(Some(cut))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        session::{
            Delivery, EventEnvelope, ModelRef, Outcome, PermissionMode, TurnEvent, TurnInput,
            TurnKind, TurnResult,
        },
        turn_projection::Projection,
        turn_runtime::TurnWriter,
    };

    fn git(directory: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(directory)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    async fn idle_rows(store: &SessionStore, id: &str) -> usize {
        let page = store
            .message_page(id, None, 50, super::super::MessageOrder::OldestFirst)
            .await
            .unwrap()
            .unwrap();
        page.messages
            .iter()
            .filter(|row| row["type"] == "idle")
            .count()
    }

    // #5089: a turn whose agent had answered showed as working for as long as Git took to keep
    // what it changed (here another conversation's snapshot of the same repository holds it).
    #[tokio::test]
    async fn a_turn_shows_ended_while_what_it_changed_is_still_being_kept() {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q"]);
        std::fs::write(project.join("notes.txt"), "before\n").unwrap();
        let store = SessionStore::new(scratch.path().join("agents/sessions"));
        let id = "ses_keeping";
        let folder = scratch.path().join("agents/sessions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            json!({
                "id": id, "projectID": "stand", "agent": "build",
                "location": {"directory": project},
                "model": {"providerID": "codex-cli", "id": "one"},
                "time": {"created": 1, "updated": 1},
            })
            .to_string(),
        )
        .unwrap();
        let input = TurnInput {
            id: "msg_keeping1".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef {
                provider: "codex-cli".into(),
                id: "one".into(),
                variant: None,
            },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            auto: false,
            start_cancel: Default::default(),
        };
        assert!(store.snapshot_start(id, &input.id, &project).await.unwrap());
        let mut writer =
            Projection::start(store.clone(), id.into(), "build".into(), &input, None, None)
                .await
                .unwrap()
                .with_snapshots(TurnSnapshots::new(vec![input.id.clone()]));
        // What the turn did, and its agent's end.
        std::fs::write(project.join("notes.txt"), "after\n").unwrap();
        let held = store.snapshots.hold(&project).await;
        let end = tokio::spawn(async move {
            writer
                .apply(&EventEnvelope {
                    position: None,
                    delivery: Delivery::Live,
                    event: TurnEvent::Finished(TurnResult {
                        outcome: Outcome::Succeeded,
                        took_prompt: true,
                        missed: Vec::new(),
                    }),
                })
                .await
        });
        let mut shown = false;
        for _ in 0..500 {
            if idle_rows(&store, id).await == 1 {
                shown = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(shown, "the turn's end waited for the repository snapshot");
        // The turn isn't over for the conversation until what it changed is kept.
        assert!(!end.is_finished());
        drop(held);
        end.await.unwrap().unwrap();
        let kept = notes(&read_agent(&folder).unwrap());
        assert_eq!(
            kept[&input.id].files.as_deref(),
            Some(&["notes.txt".to_owned()][..])
        );
    }
}
