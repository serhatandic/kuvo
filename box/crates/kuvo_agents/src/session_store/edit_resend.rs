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
    /// after the rollback record has been removed.
    pub(crate) async fn edit_resend(
        &self,
        id: &str,
        message: &str,
        mut input: Input,
        roster: Option<std::sync::Arc<crate::roster::Roster>>,
    ) -> io::Result<()> {
        self.recover_edit(id).await?;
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
        let journal = self.mutate_existing(id, move |folder| {
            let db = folder.join(TRANSCRIPT);
            if !db.exists() { write_messages(folder, vec![])?; }
            let db = open_transcript(&db)?;
            let mut stmt = db.prepare("SELECT body FROM message WHERE position >= (SELECT position FROM message WHERE id=?1) ORDER BY position").map_err(io::Error::other)?;
            let rows = stmt.query_map([cut], |row| row.get::<_, String>(0)).map_err(io::Error::other)?
                .map(|row| -> io::Result<Value> { Ok(serde_json::from_str(&row.map_err(io::Error::other)?)?) })
                .collect::<io::Result<Vec<_>>>()?;
            if rows.is_empty() { return Err(ErrorKind::NotFound.into()); }
            let backup = Rollback { directory: backup_directory, tree: now, paths: backup_paths, agent: read_agent(folder)?, rows };
            files::write_atomic(&folder.join(JOURNAL), &serde_json::to_vec(&backup)?)
        }).await;
        match journal {
            Ok(true) => {}
            Ok(false) => return Err(ErrorKind::NotFound.into()),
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
            let receipt = json!({"messageID":message,"input":input});
            input.keep_for_next();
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
            Ok::<_, io::Error>(())
        }.await;
        if let Err(error) = result {
            if self.edit_pending(id) {
                self.recover_edit(id).await?;
            }
            return Err(error);
        }
        self.lines
            .send_modify(|count| *count = count.wrapping_add(1));
        Ok(())
    }
}
