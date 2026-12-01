//! Edit-and-resend uses the durable inbox as its delivery boundary. Before it
//! accepts the new input, a rollback record covers both the repository and the
//! removed transcript. No native turn is started while that record exists.
use super::snapshot_notes::notes;
use super::{SessionStore, TRANSCRIPT, open_transcript, read_agent, write_messages};
use crate::inbox::Input;
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    io::{self, ErrorKind},
    path::PathBuf,
};

pub(super) const JOURNAL: &str = "edit-resend-v1.json";

#[derive(Serialize, Deserialize)]
struct Rollback {
    directory: PathBuf,
    tree: String,
    paths: Vec<String>,
    agent: Map<String, Value>,
    rows: Vec<Value>,
}

impl SessionStore {
    pub(crate) async fn edit_receipt(
        &self,
        id: &str,
        message: &str,
        input: &Input,
    ) -> io::Result<bool> {
        let agent = self.snapshot_agent(id).await?;
        Ok(agent.get("editResendReceipt") == Some(&json!({"messageID":message, "input":input})))
    }

    pub(crate) fn edit_pending(&self, id: &str) -> bool {
        self.folder(id)
            .is_some_and(|folder| folder.join(JOURNAL).exists())
    }

    pub(crate) async fn recover_edit(&self, id: &str) -> io::Result<()> {
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        let Some(bytes) = tokio::fs::read(folder.join(JOURNAL))
            .await
            .map(Some)
            .or_else(|error| {
                if error.kind() == ErrorKind::NotFound {
                    Ok(None)
                } else {
                    Err(error)
                }
            })?
        else {
            return Ok(());
        };
        let backup: Rollback = serde_json::from_slice(&bytes)?;
        self.snapshots
            .restore_edit_rollback(&backup.directory, &backup.tree, &backup.paths)
            .await?;
        let restored = self
            .mutate_during_edit(id, move |folder| {
                write_messages(folder, backup.rows)?;
                files::write_atomic(
                    &folder.join("agent.json"),
                    &serde_json::to_vec(&backup.agent)?,
                )?;
                files::remove_file_synced(&folder.join(JOURNAL))
            })
            .await?;
        if !restored {
            return Err(ErrorKind::NotFound.into());
        }
        Ok(())
    }

    /// All work before the durable acceptance is reversible. The resident
    /// closes native threads before calling this, and wakes the new input only
    /// after the rollback record has been removed. An input with only new
    /// words keeps the rest of the message it replaces ([`carry_over`]); the
    /// input as accepted is returned. Its receipt is the input as asked, so a
    /// retry after the message is gone still matches.
    pub(crate) async fn edit_resend(
        &self,
        id: &str,
        message: &str,
        mut input: Input,
        roster: Option<std::sync::Arc<crate::roster::Roster>>,
    ) -> io::Result<Input> {
        self.recover_edit(id).await?;
        let receipt = json!({"messageID":message,"input":input});
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?;
        let directory = PathBuf::from(header.directory().ok_or(ErrorKind::NotFound)?);
        if header
            .into_fields()
            .get("revert")
            .is_some_and(|v| !v.is_null())
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Finish Undo or Redo first.",
            ));
        }
        let _pin = self.snapshots.pin(&directory).await?;
        if !self.edit_available(id, message, false).await? {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "The files from before that message are no longer available.",
            ));
        }
        let status = self.revert_status(id, message).await?;
        if status["canRestoreFiles"] != true {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "The files from before that message are no longer available.",
            ));
        }
        let paths: Vec<String> = serde_json::from_value(status["paths"].clone())?;
        let agent = self.snapshot_agent(id).await?;
        let marks = notes(&agent);
        let mark = marks.get(message).ok_or(ErrorKind::NotFound)?;
        let before = mark.before.as_deref().ok_or(ErrorKind::NotFound)?;
        let now = self
            .snapshots
            .take(&directory)
            .await?
            .ok_or_else(|| io::Error::other("Couldn't keep the current files."))?;
        self.snapshots
            .check_edit_paths(&directory, &now, &paths)
            .await?;
        let cut = message.to_owned();
        let backup_paths = paths.clone();
        let backup_directory = directory.clone();
        let journal = self.mutate_existing_with(id, move |folder| {
            let db = folder.join(TRANSCRIPT);
            if !db.exists() { write_messages(folder, vec![])?; }
            let db = open_transcript(&db)?;
            let mut stmt = db.prepare("SELECT body FROM message WHERE position >= (SELECT position FROM message WHERE id=?1) ORDER BY position").map_err(io::Error::other)?;
            let rows = stmt.query_map([cut], |row| row.get::<_, String>(0)).map_err(io::Error::other)?
                .map(|row| -> io::Result<Value> { Ok(serde_json::from_str(&row.map_err(io::Error::other)?)?) })
                .collect::<io::Result<Vec<_>>>()?;
            if rows.is_empty() { return Err(ErrorKind::NotFound.into()); }
            let original = rows[0].clone();
            let backup = Rollback { directory: backup_directory, tree: now, paths: backup_paths, agent: read_agent(folder)?, rows };
            files::write_atomic(&folder.join(JOURNAL), &serde_json::to_vec(&backup)?)?;
            Ok(original)
        }).await;
        match journal {
            Ok(Some(original)) => carry_over(&original, &mut input),
            Ok(None) => return Err(ErrorKind::NotFound.into()),
            Err(error) => {
                // No files have changed yet, even if publishing the journal
                // succeeded but its final directory sync did not.
                if let Some(folder) = self.folder(id) {
                    let path = folder.join(JOURNAL);
                    tokio::task::spawn_blocking(move || files::remove_file_synced(&path)).await??;
                }
                return Err(error);
            }
        }
        let session = id.to_owned();
        let result = async {
            self.snapshots.restore(&directory, before, &paths, mark.at).await?;
            let cut = message.to_owned();
            input.keep_for_next();
            let accepted = input.clone();
            let saved = self.mutate_during_edit(id, move |folder| {
                let mut db = open_transcript(&folder.join(TRANSCRIPT))?;
                db.pragma_update(None, "synchronous", "FULL").map_err(io::Error::other)?;
                let tx = db.transaction().map_err(io::Error::other)?;
                let mut stmt = tx.prepare("SELECT id FROM message WHERE position >= (SELECT position FROM message WHERE id=?1)").map_err(io::Error::other)?;
                let removed = stmt.query_map([&cut], |row| row.get::<_, String>(0)).map_err(io::Error::other)?
                    .collect::<Result<std::collections::BTreeSet<_>, _>>().map_err(io::Error::other)?;
                drop(stmt);
                let rows = super::cut_rows(&tx, &cut)?;
                let header = super::read_header(folder, &session)?.ok_or(ErrorKind::NotFound)?;
                let mut agent = read_agent(folder)?;
                super::cut_threads(folder, &header, &mut agent, &rows, roster.as_deref())?;
                tx.execute("DELETE FROM message WHERE position >= (SELECT position FROM message WHERE id=?1)", [&cut]).map_err(io::Error::other)?;
                let mut marks = notes(&agent);
                marks.retain(|id, _| !removed.contains(id));
                agent.insert("snapshots".into(), json!(marks));
                for key in super::LEGACY { agent.remove(key); }
                // Everything waiting after the edited message leaves too.
                for key in ["inboxHeld", "inboxInTurn", "revertNow", "revertAt", "revertFiles"] { agent.remove(key); }
                agent.insert("inbox".into(), json!([input]));
                agent.insert("editResendReceipt".into(), receipt);
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                tx.commit().map_err(io::Error::other)?;
                let journal = folder.join(JOURNAL);
                match files::remove_file_synced(&journal) {
                    // Unlink is the acceptance point; the subsequent sync may
                    // report an error even though the journal is already gone.
                    Err(error) if !journal.exists() => {
                        eprintln!("Kuvo could not sync the accepted edit's directory: {error}");
                        Ok(())
                    }
                    removed => removed,
                }
            }).await?;
            if !saved { return Err(ErrorKind::NotFound.into()); }
            Ok::<_, io::Error>(accepted)
        }.await;
        let accepted = match result {
            Ok(accepted) => accepted,
            Err(error) => {
                if self.edit_pending(id) {
                    self.recover_edit(id).await?;
                }
                return Err(error);
            }
        };
        self.lines
            .send_modify(|count| *count = count.wrapping_add(1));
        Ok(accepted)
    }
}

/// What an edit that brings only new words (no files, no metadata) keeps of
/// your message it replaces, `original` (its row), as a send in its place
/// would have it: the blocks after its words (a widget's answer, the agents
/// named, comments on the changes, the attached files' note, from a phone),
/// its parts with the new words, and its files. A part pasted is still marked
/// where the same words are in the new ones; an agent no longer named with &
/// is left out.
fn carry_over(original: &Value, input: &mut Input) {
    if !input.files.is_empty() || input.metadata.is_some() {
        return;
    }
    let words = input.text.trim().to_owned();
    let text = original["text"].as_str().unwrap_or_default();
    let mut metadata = original["metadata"].as_object().cloned();
    let parts = metadata
        .as_mut()
        .and_then(|metadata| metadata.get_mut("kuvo")?.get_mut("parts")?.as_object_mut());
    if let Some(parts) = parts {
        let before = parts
            .get("words")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let mut tail = text
            .trim_start()
            .strip_prefix(before.as_str())
            .unwrap_or_default()
            .to_owned();
        let pasted = moved_pastes(parts.get("pasted"), &before, &words);
        let (kept, dropped) = named_still(parts.get("agents"), &words);
        if !dropped.is_empty() {
            tail = without_named(&tail, &dropped);
        }
        parts.insert("words".into(), json!(words));
        match pasted {
            Some(pasted) if !pasted.is_empty() => parts.insert("pasted".into(), json!(pasted)),
            _ => parts.remove("pasted"),
        };
        if kept.is_empty() {
            parts.remove("agents");
        } else {
            parts.insert("agents".into(), Value::Array(kept));
        }
        input.text = words + &tail;
    }
    input.metadata = metadata;
    input.files = original["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(sent_file)
        .collect();
}

/// The pasted parts of `before` (UTF-8 byte offsets) where the same words are
/// in `after`, in order; none that isn't.
fn moved_pastes(given: Option<&Value>, before: &str, after: &str) -> Option<Vec<Value>> {
    let mut from = 0;
    let mut moved = Vec::new();
    for each in given?.as_array()? {
        let (Some(start), Some(end)) = (each["start"].as_u64(), each["end"].as_u64()) else {
            continue;
        };
        let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
            continue;
        };
        let Some(pasted) = before.get(start..end).filter(|pasted| !pasted.is_empty()) else {
            continue;
        };
        let Some(at) = after.get(from..).and_then(|rest| rest.find(pasted)) else {
            continue;
        };
        let start = from + at;
        moved.push(json!({"start": start, "end": start + pasted.len()}));
        from = start + pasted.len();
    }
    Some(moved)
}

/// The agents a message named that `words` still names with &, and the
/// sessions of those it doesn't.
fn named_still(given: Option<&Value>, words: &str) -> (Vec<Value>, Vec<String>) {
    let folded = words.to_lowercase();
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for agent in given.and_then(Value::as_array).into_iter().flatten() {
        let name = agent["name"].as_str().unwrap_or_default();
        if !name.is_empty() && folded.contains(&format!("&{}", name.to_lowercase())) {
            kept.push(agent.clone());
        } else if let Some(session) = agent["session"].as_str() {
            dropped.push(session.to_owned());
        }
    }
    (kept, dropped)
}

/// `tail` without the named agents' lines for `sessions`, and without their
/// block once it names none.
fn without_named(tail: &str, sessions: &[String]) -> String {
    const OPENING: &str = "<named-agents>";
    const CLOSING: &str = "</named-agents>";
    let (Some(open), Some(close)) = (tail.find(OPENING), tail.find(CLOSING)) else {
        return tail.to_owned();
    };
    if close < open {
        return tail.to_owned();
    }
    let block = &tail[open..close + CLOSING.len()];
    // (Each line is `- &Name (ses_…): …`.)
    let lines: Vec<&str> = block
        .split('\n')
        .filter(|line| {
            !(line.starts_with("- &")
                && sessions
                    .iter()
                    .any(|session| line.contains(&format!("({session})"))))
        })
        .collect();
    let before = tail[..open].trim_end_matches('\n');
    let after = &tail[close + CLOSING.len()..];
    if lines.iter().any(|line| line.starts_with("- &")) {
        format!("{before}\n\n{}{after}", lines.join("\n"))
    } else {
        format!("{before}{after}")
    }
}

/// A file as the message's row lists it (`{mime, name, source}`), as an input
/// carries it again (`{uri, name}`): a file by its address, or one kept inline
/// as a `data:` address.
fn sent_file(file: &Value) -> Option<Value> {
    let uri = match file["source"]["type"].as_str() {
        Some("uri") => file["source"]["uri"].as_str()?.to_owned(),
        Some("inline") => format!(
            "data:{};base64,{}",
            file["mime"].as_str()?,
            file["data"].as_str()?
        ),
        _ => file["uri"].as_str()?.to_owned(),
    };
    let mut sent = json!({"uri": uri});
    if let Some(name) = file["name"].as_str() {
        sent["name"] = json!(name);
    }
    Some(sent)
}
