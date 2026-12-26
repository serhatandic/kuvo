//! Edit-and-resend uses the durable inbox as its delivery boundary. Before it
//! accepts the new input, a rollback record covers both the repository and the
//! removed transcript. No native turn is started while that record exists.
use super::snapshot_notes::{FILES_GONE, Going, Marks, NOT_EDITABLE, REVERT, say_left, written_by_you};
use super::{Rewinding, SessionStore, TRANSCRIPT, line::Line, open_transcript, read_agent, undo_rows::{Kept, Taken}, write_messages};
use crate::{inbox::Input, session_runs::EditNameLookup};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

/// In `agent.json`, beside the receipt of the last edit: what it says of the files it left.
const LEFT: &str = "editResendLeft";

/// Beside an edit's words (`Input.other`), and never kept: whether one of the person's own apps sent
/// it. Without it, the edit isn't marked as theirs.
pub const BY_PERSON: &str = "byPerson";

pub(super) const JOURNAL: &str = "edit-resend-v1.json";

// COMPAT(2027-03-11): A settled record has no rollback payload, so an older reader refuses it
// rather than undoing an edit it does not understand.
// Goes when supported upgrades, restores and rollbacks no longer need the old records.
#[derive(Deserialize)]
#[serde(untagged)]
enum Journal {
    Rollback(Rollback),
    Settled(Settled),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settled {
    committed: bool,
}

pub(super) fn pending(folder: &Path) -> bool {
    !matches!(std::fs::symlink_metadata(folder.join(JOURNAL)),
        Err(error) if error.kind() == ErrorKind::NotFound)
}

/// Seal a non-rollback marker before retiring the journal. If the unlink's
/// barrier fails, only the settled marker may reappear, never the old rollback.
fn retire_settled(folder: &Path) -> io::Result<()> {
    let journal = folder.join(JOURNAL);
    files::write_atomic(&journal, br#"{"committed":true}"#)?;
    files::remove_file_synced(&journal)
}


/// The files an edit takes back: the tree from before the message, when it was kept, the tree
/// of how they are now (to put them back if the edit fails), and the paths that change.
struct FilesBack {
    before: String,
    at: Option<u64>,
    now: String,
    paths: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Rollback {
    directory: PathBuf,
    /// The files as they were, where the edit takes them back too (none where they stay).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tree: Option<String>,
    paths: Vec<String>,
    agent: Map<String, Value>,
    /// What the edit takes away of Undo's notes. (None where they're in `agent`.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    undo: Option<Taken>,
    /// What waited. (None from a Kuvo that kept it in `agent`.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    line: Option<Line>,
    rows: Vec<Value>,
}

impl SessionStore {
    pub(crate) async fn edit_receipt(
        &self,
        id: &str,
        message: &str,
        input: &Input,
    ) -> io::Result<bool> {
        if self.edit_pending(id) {
            return Err(io::Error::new(ErrorKind::WouldBlock, "A message edit is being settled."));
        }
        let agent = self.snapshot_agent(id).await?;
        let matches = agent.get("editResendReceipt") == Some(&json!({"messageID":message, "input":input}));
        if matches {
            let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
            tokio::task::spawn_blocking(move || {
                files::seal_file(&folder.join("agent.json"))?;
                files::seal_state(&folder.join(JOURNAL))
            }).await??;
        }
        Ok(matches)
    }

    /// The answer to the edit that sent `input`, asked again too: the files it left, as Undo says it.
    pub(crate) async fn edit_answer(&self, id: &str, input: &str) -> io::Result<Value> {
        let agent = self.snapshot_agent(id).await?;
        let mut answer = agent.get(LEFT).filter(|left| left["id"] == input).cloned().unwrap_or_else(|| json!({}));
        answer["id"] = json!(input);
        Ok(answer)
    }

    pub(crate) fn edit_pending(&self, id: &str) -> bool {
        self.folder(id)
            .is_some_and(|folder| pending(&folder))
    }

    /// (Only on the conversation's own line: an edit under way has the same record as one cut short.)
    pub(crate) async fn recover_edit(&self, line: &Rewinding) -> io::Result<()> {
        let id = line.session();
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
        let backup = match serde_json::from_slice::<Journal>(&bytes)? {
            Journal::Rollback(backup) => backup,
            Journal::Settled(Settled { committed: true }) => {
                let retired = self.mutate_during_edit(id, |folder| {
                    let journal = folder.join(JOURNAL);
                    files::seal_file(&journal)?;
                    files::remove_file_synced(&journal)
                }).await?;
                return if retired { Ok(()) } else { Err(ErrorKind::NotFound.into()) };
            }
            Journal::Settled(_) => return Err(ErrorKind::InvalidData.into()),
        };
        if let Some(tree) = &backup.tree {
            self.snapshots
                .restore_edit_rollback(&backup.directory, tree, &backup.paths)
                .await?;
        }
        let (session, lines, place) = (id.to_owned(), self.kept_lines.clone(), self.undo_place(id));
        let restored = self
            .mutate_during_edit(id, move |folder| {
                write_messages(folder, backup.rows)?;
                let mut agent = backup.agent;
                let filed = Line::take_from(&mut agent)?;
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                if let Some(undo) = backup.undo {
                    place.change(folder, |kept| kept.put_back(&undo))?;
                }
                lines.set(&session, folder, backup.line.unwrap_or(filed))?;
                retire_settled(folder)
            })
            .await?;
        if !restored {
            return Err(ErrorKind::NotFound.into());
        }
        Ok(())
    }

    /// Check a blank replacement before interrupting a running turn. Its
    /// original attachments and blocks may still make it a real message.
    pub(crate) async fn check_edit_content(
        &self,
        id: &str,
        message: &str,
        input: &Input,
    ) -> io::Result<()> {
        if !empty(input) {
            return Ok(());
        }
        if !input.files.is_empty() || input.metadata.is_some() {
            return Err(empty_edit());
        }
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        let message = message.to_owned();
        let original = tokio::task::spawn_blocking(move || -> io::Result<Value> {
            let db = folder.join(TRANSCRIPT);
            if db.exists() {
                let db =
                    kuvo_store::sqlite::open_agent_index(&db, std::time::Duration::from_secs(1))
                        .map_err(io::Error::other)?;
                let body: String = db
                    .query_row("SELECT body FROM message WHERE id=?1", [&message], |row| {
                        row.get(0)
                    })
                    .map_err(io::Error::other)?;
                Ok(serde_json::from_str(&body)?)
            } else {
                let bytes =
                    files::read(&folder.join("messages.json"))?.ok_or(ErrorKind::NotFound)?;
                let rows: Vec<Value> = serde_json::from_slice(&bytes)?;
                rows.into_iter()
                    .find(|row| row["id"] == message)
                    .ok_or(ErrorKind::NotFound.into())
            }
        })
        .await??;
        let mut replaced = input.clone();
        carry_over(&original, &mut replaced, None);
        if empty(&replaced) {
            return Err(empty_edit());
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
        input: Input,
        roster: Option<std::sync::Arc<crate::roster::Roster>>,
        names: Option<&EditNameLookup>,
    ) -> io::Result<Input> {
        let line = self.rewinding(id).await;
        let edited = self.edit_and_resend(&line, message, input, roster, names).await;
        self.settle_own(&line, false).await;
        edited
    }

    async fn edit_and_resend(
        &self,
        line: &Rewinding,
        message: &str,
        input: Input,
        roster: Option<std::sync::Arc<crate::roster::Roster>>,
        names: Option<&EditNameLookup>,
    ) -> io::Result<Input> {
        let id = line.session();
        self.recover_edit(line).await?;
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
        // The files go back too where they're kept (a Git repository); elsewhere they stay.
        let mut stay = Vec::new();
        let restoring = match self.edit_candidates(id, message, false).await? {
            Some(Going::Words(editable)) if editable.contains(message) => None,
            Some(Going::Words(_)) => {
                return Err(io::Error::new(ErrorKind::InvalidInput, NOT_EDITABLE));
            }
            Some(Going::Files(directory, candidates)) => {
                let kept = match candidates.get(message) {
                    Some(tree) => self.snapshots.available(&directory, tree).await?,
                    None => false,
                };
                if !kept {
                    return Err(self.no_files(id, message).await);
                }
                let status = self.revert_status(id, message).await?;
                if status["canRestoreFiles"] != true {
                    return Err(io::Error::new(ErrorKind::InvalidInput, FILES_GONE));
                }
                let paths: Vec<String> = serde_json::from_value(status["paths"].clone())?;
                stay = serde_json::from_value(status["left"].clone()).unwrap_or_default();
                let mark = self.file_notes(id, [message.to_owned()]).await?.remove(message).ok_or(ErrorKind::NotFound)?;
                let before = mark.before.clone().ok_or(ErrorKind::NotFound)?;
                let now = self.files_now(&directory).await?;
                self.snapshots
                    .check_edit_paths(&directory, &now, &paths)
                    .await?;
                Some(FilesBack { before, at: mark.at, now, paths })
            }
            None => return Err(io::Error::new(ErrorKind::InvalidInput, FILES_GONE)),
        };
        let own = self.take_back_own(line, message).await?;
        let mut left = json!({});
        say_left(&mut left, &stay, &own);
        if left["warning"].is_null() { left = Value::Null } else { left["id"] = json!(input.id) }
        let cut = message.to_owned();
        let backup_tree = restoring.as_ref().map(|back| back.now.clone());
        let backup_paths = restoring.as_ref().map(|back| back.paths.clone()).unwrap_or_default();
        let backup_directory = directory.clone();
        let names = names.cloned();
        let (waited, lines, place) = (id.to_owned(), self.kept_lines.clone(), self.undo_place(id));
        let journal = self.mutate_existing_with(id, move |folder| {
            place.ready(folder)?;
            let db = folder.join(TRANSCRIPT);
            if !db.exists() { write_messages(folder, vec![])?; }
            let db = open_transcript(&db)?;
            let mut stmt = db.prepare("SELECT body FROM message WHERE position >= (SELECT position FROM message WHERE id=?1) ORDER BY position").map_err(io::Error::other)?;
            let rows = stmt.query_map([&cut], |row| row.get::<_, String>(0)).map_err(io::Error::other)?
                .map(|row| -> io::Result<Value> { Ok(serde_json::from_str(&row.map_err(io::Error::other)?)?) })
                .collect::<io::Result<Vec<_>>>()?;
            if rows.is_empty() { return Err(ErrorKind::NotFound.into()); }
            let mut input = input;
            let person = input.other.remove(BY_PERSON) == Some(Value::Bool(true));
            carry_over(&rows[0], &mut input, names.as_ref());
            if empty(&input) { return Err(empty_edit()); }
            kuvo_store::message_origin::mark_person(&mut input.metadata, person);
            let agent = read_agent(folder)?;
            let kept = Kept::of(&db, &agent)?;
            let removed = rows.iter().filter_map(|row| row["id"].as_str()).collect();
            let undo = kept.are_rows().then(|| kept.undo().before_cut(&cut, &removed)).transpose()?;
            let backup = Rollback { directory: backup_directory, tree: backup_tree, paths: backup_paths, agent, undo, line: lines.read(&waited)?, rows };
            files::write_atomic(&folder.join(JOURNAL), &serde_json::to_vec(&backup)?)?;
            Ok(input)
        }).await;
        let mut input = match journal {
            Ok(Some(input)) => input,
            Ok(None) => return Err(ErrorKind::NotFound.into()),
            Err(error) => {
                // No files have changed yet, even if publishing the journal
                // succeeded but its final directory sync did not.
                if let Some(folder) = self.folder(id) {
                    tokio::task::spawn_blocking(move || retire_settled(&folder)).await??;
                }
                return Err(error);
            }
        };
        let session = id.to_owned();
        input.keep_for_next();
        let accepted = input.clone();
        let expected_receipt = receipt.clone();
        let lines = self.kept_lines.clone();
        let result = async {
            if let Some(back) = &restoring {
                self.snapshots.restore(&directory, &back.before, &back.paths, back.at).await?;
            }
            let cut = message.to_owned();
            let saved = self.mutate_during_edit(id, move |folder| {
                let _change = kuvo_store::attachment_changes::begin();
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
                let kept = Kept::of(&tx, &agent)?;
                let places = kept.undo().places(&cut)?;
                super::cut_threads(folder, &header, &mut agent, &rows, roster.as_deref(), &places)?;
                let _rewriting = super::rewrites::begin(folder);
                tx.execute("DELETE FROM message WHERE position >= (SELECT position FROM message WHERE id=?1)", [&cut]).map_err(io::Error::other)?;
                kept.undo().cut(&cut, &removed.iter().map(String::as_str).collect(), agent.get("threads").and_then(Value::as_object))?;
                kept.file(&mut agent)?;
                for key in super::LEGACY { agent.remove(key); }
                // What you had waiting after the edited message leaves too. Another agent's
                // letter, a wake-up or a note of the box's waiting there didn't follow it: it
                // waits on, after the new words.
                let mut line = lines.read(&session)?.ok_or(ErrorKind::InvalidData)?;
                let edited = input.id.clone();
                let others = std::mem::take(&mut line.inputs).into_iter()
                    .filter(|waiting| waiting.id != edited && waiting.synthetic.is_none() && waiting.card_answer.is_none() && !yours(waiting))
                    .map(|mut waiting| {
                        waiting.held = false;
                        waiting.send_now = false;
                        waiting.start_state = None;
                        waiting.steer_receipt = None;
                        waiting
                    });
                line.inputs = std::iter::once(input).chain(others).collect();
                for key in [LEFT].into_iter().chain(REVERT) { agent.remove(key); }
                agent.insert("editResendReceipt".into(), receipt);
                if !left.is_null() { agent.insert(LEFT.into(), left); }
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                tx.commit().map_err(io::Error::other)?;
                lines.set(&session, folder, line)?;
                retire_settled(folder)
            }).await?;
            if !saved { return Err(ErrorKind::NotFound.into()); }
            Ok::<_, io::Error>(())
        }.await;
        if let Err(error) = result {
            // A failed final barrier has an ambiguous outcome. Recovery
            // either restores the old state or seals the settled marker;
            // only a matching *durable* inbox receipt permits success.
            self.recover_edit(line).await?;
            let agent = self.snapshot_agent(id).await?;
            if agent.get("editResendReceipt") != Some(&expected_receipt) {
                return Err(error);
            }
            let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
            tokio::task::spawn_blocking(move || {
                files::seal_file(&folder.join("agent.json"))?;
                files::seal_state(&folder.join(JOURNAL))
            }).await??;
        }
        self.lines
            .send_modify(|count| *count = count.wrapping_add(1));
        Ok(accepted)
    }
}

/// The blocks a send adds after the words (`kuvo_engine` parts), by their
/// opening lines.
const OPENINGS: [&str; 5] = [
    "<from-widget>",
    "<named-agents>",
    "<review-comments>",
    "<attached-files>",
    "<from-phone>",
];

/// What an edit that brings only new words (no files, no metadata) keeps of
/// your message it replaces, `original` (its row), as a send in its place
/// would have it: the blocks after its words (a widget's answer, the agents
/// named, comments on the changes, the attached files' note, from a phone),
/// its parts with the new words, and its files. A part pasted is still marked
/// where the same words are in the new ones; an agent no longer named with @
/// is left out. Who it was from (another agent's letter) and a wake-up's card
/// aren't kept: the new words are yours.
fn carry_over(original: &Value, input: &mut Input, names: Option<&EditNameLookup>) {
    // Explicit metadata is an already-composed prompt, not a promise to
    // carry its old blocks over. The pasted field is of the new raw words.
    let provided_pasted = input.other.remove("pasted");
    if input.metadata.is_some() {
        return;
    }
    let keep_files = input.files.is_empty();
    let original = if keep_files { original } else { &Value::Null };
    let raw_words = &input.text;
    let mut words = raw_words.trim().to_owned();
    // (A block's opening in what was written isn't read as one, as a send escapes it.)
    for opening in OPENINGS {
        words = words.replace(&format!("{opening}\n"), &format!("{opening} \n"));
    }
    let text = original["text"].as_str().unwrap_or_default();
    let mut metadata = original["metadata"].as_object().cloned();
    if let Some(kuvo) = metadata
        .as_mut()
        .and_then(|metadata| metadata.get_mut("kuvo")?.as_object_mut())
    {
        kuvo.retain(|key, _| key == "parts");
    }
    let old_parts = &original["metadata"]["kuvo"]["parts"];
    let before = old_parts["words"].as_str().unwrap_or_default();
    let mut tail = if old_parts.is_object() {
        blocks_after(text, before).to_owned()
    } else {
        String::new()
    };
    let named = old_parts["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|agent| {
            let line = named_line(&tail, agent["session"].as_str()?)?;
            Some((agent.clone(), line.to_owned()))
        })
        .collect::<Vec<_>>();
    let resolved = names.map(|lookup| lookup(&words, &named));
    let has_names = resolved
        .as_ref()
        .is_some_and(|(agents, _)| !agents.is_empty());
    if provided_pasted.is_some() || has_names {
        let metadata = metadata.get_or_insert_with(Map::new);
        let kuvo = metadata.entry("kuvo").or_insert_with(|| json!({}));
        if !kuvo.is_object() {
            *kuvo = json!({});
        }
        if !kuvo["parts"].is_object() {
            kuvo["parts"] = json!({});
        }
    }
    let parts = metadata
        .as_mut()
        .and_then(|metadata| metadata.get_mut("kuvo")?.get_mut("parts")?.as_object_mut());
    if let Some(parts) = parts {
        let pasted = match provided_pasted {
            Some(ref given) => Some(explicit_pastes(given, raw_words, &words)),
            None => moved_pastes(parts.get("pasted"), before, &words),
        };
        let (kept, block) = resolved.unwrap_or_default();
        tail = with_named(&tail, &block);
        parts.insert("words".into(), json!(words));
        parts.remove("mail");
        match pasted {
            Some(pasted) if !pasted.is_empty() => parts.insert("pasted".into(), json!(pasted)),
            _ => parts.remove("pasted"),
        };
        if kept.is_empty() {
            parts.remove("agents");
        } else {
            parts.insert("agents".into(), Value::Array(kept));
        }
    }
    // (A paragraph apart, as a send puts each block after the words.)
    let tail = tail.trim_start_matches(['\n', '\r', ' ']);
    input.text = match (words.is_empty(), tail.is_empty()) {
        (_, true) => words,
        (true, false) => tail.to_owned(),
        (false, false) => format!("{words}\n\n{tail}"),
    };
    input.metadata = metadata;
    if keep_files {
        input.files = original["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(sent_file)
            .collect();
    }
}

/// A message waiting in line that's yours: one you wrote, or your answer on a card (to a question
/// of the turn being taken back). Not another agent's letter, a wake-up, a group chat's work or a
/// note of the box's.
fn yours(input: &Input) -> bool {
    let kuvo = input.metadata.as_ref().and_then(|metadata| metadata.get("kuvo"));
    input.text.starts_with("[The user answered]") || written_by_you(&Marks::of(kuvo), &input.text)
}

fn empty(input: &Input) -> bool {
    input.text.trim().is_empty() && input.prompt_as_sent().files.is_empty()
}

fn empty_edit() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, "Give the edited message.")
}

/// The explicitly supplied pasted spans, of the new words before trimming.
/// If the client supplies these it describes all the pasted text now.
fn explicit_pastes(given: &Value, raw: &str, words: &str) -> Vec<Value> {
    if raw.trim() != words {
        return Vec::new();
    }
    let lead = raw.len() - raw.trim_start().len();
    let at = |value: &Value| {
        value
            .as_u64()
            .and_then(|at| usize::try_from(at).ok())
            .map(|at| at.saturating_sub(lead).min(words.len()))
    };
    let mut after = 0;
    given
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|each| {
            let (start, end) = (at(&each["start"])?, at(&each["end"])?);
            if start < after
                || start >= end
                || !words.is_char_boundary(start)
                || !words.is_char_boundary(end)
            {
                return None;
            }
            after = end;
            Some(json!({"start":start,"end":end}))
        })
        .take(100)
        .collect()
}

/// A complete leading block, starting at its opening line, through its
/// closing line. Never search inside a later review comment or a file note.
fn leading_block(tail: &str, opening: &str, closing: &str) -> Option<std::ops::Range<usize>> {
    let start = tail.len() - tail.trim_start_matches(['\n', '\r', ' ']).len();
    let body = tail[start..].strip_prefix(opening)?.strip_prefix('\n')?;
    let end = body.match_indices(closing).find_map(|(at, _)| {
        let after = &body[at + closing.len()..];
        (body[..at].ends_with('\n') && (after.is_empty() || after.starts_with('\n')))
            .then_some(start + opening.len() + 1 + at + closing.len())
    })?;
    Some(start..end)
}

fn after_widget(tail: &str) -> usize {
    leading_block(tail, "<from-widget>", "</from-widget>").map_or(0, |span| span.end)
}

fn named_span(tail: &str) -> Option<std::ops::Range<usize>> {
    let at = after_widget(tail);
    let span = leading_block(&tail[at..], "<named-agents>", "</named-agents>")?;
    Some(at + span.start..at + span.end)
}

/// An old line, only within the actual named block, for a previously selected
/// address.
fn named_line<'a>(tail: &'a str, session: &str) -> Option<&'a str> {
    tail[named_span(tail)?]
        .lines()
        .find(|line| (line.starts_with("- @") || line.starts_with("- &")) && line.contains(&format!("({session}):")))
}

/// Replace the old block or insert a new one in the ordinary send's order,
/// after a widget answer and before review comments or attachments.
fn with_named(tail: &str, block: &str) -> String {
    let (before, after) = if let Some(span) = named_span(tail) {
        (&tail[..span.start], &tail[span.end..])
    } else if block.is_empty() {
        return tail.to_owned();
    } else {
        tail.split_at(after_widget(tail))
    };
    [before.trim(), block, after.trim()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The blocks a message's `text` has after its words, `words`: what follows
/// them, or, where its text doesn't start with them (another agent's letter,
/// words escaped as they were sent), from the first block's opening line on.
fn blocks_after<'a>(text: &'a str, words: &str) -> &'a str {
    if let Some(tail) = text.trim_start().strip_prefix(words) {
        return tail;
    }
    let first = OPENINGS
        .iter()
        .flat_map(|opening| {
            let line = format!("{opening}\n");
            text.match_indices(line.as_str())
                .map(|(at, _)| at)
                .collect::<Vec<_>>()
        })
        .filter(|&at| at == 0 || text[..at].ends_with('\n'))
        .min();
    first.map_or("", |at| &text[at..])
}

/// The pasted parts of `before` (UTF-8 byte offsets) where the same words are
/// in `after`, in order: where they were, or as far along as the words around
/// them moved, else where they're found next; none that isn't there.
fn moved_pastes(given: Option<&Value>, before: &str, after: &str) -> Option<Vec<Value>> {
    let moved_by = after.len() as i64 - before.len() as i64;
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
        let there = |at: usize| at >= from && after.get(at..at + pasted.len()) == Some(pasted);
        let shifted = usize::try_from(start as i64 + moved_by).ok();
        let found = if there(start) {
            Some(start)
        } else if let Some(at) = shifted.filter(|&at| there(at)) {
            Some(at)
        } else {
            after
                .get(from..)
                .and_then(|rest| rest.find(pasted))
                .map(|at| from + at)
        };
        let Some(start) = found else { continue };
        moved.push(json!({"start": start, "end": start + pasted.len()}));
        from = start + pasted.len();
    }
    Some(moved)
}

/// A file as the message's row lists it (`{mime, name, source}`), as an input
/// carries it again (`{uri, name, mime}`): a file by its address, or one kept inline
/// as a `data:` address.
pub(crate) fn sent_file(file: &Value) -> Option<Value> {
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
    if let Some(mime) = file["mime"].as_str() {
        sent["mime"] = json!(mime);
    }
    if let Some(name) = file["name"].as_str() {
        sent["name"] = json!(name);
    }
    Some(sent)
}

#[cfg(test)]
mod carry_over_tests {
    use super::*;
    use crate::inbox::Delivery;

    fn edited(original: Value, words: &str) -> Input {
        let mut input = Input::new("msg_new".into(), words.into(), Vec::new(), Delivery::Steer);
        carry_over(&original, &mut input, None);
        input
    }

    fn parts(input: &Input) -> &Value {
        &input.metadata.as_ref().expect("its metadata")["kuvo"]["parts"]
    }

    #[test]
    fn new_words_keep_the_blocks_files_and_pasted_part() {
        let log = "error: it broke";
        let original = json!({
            "text": format!("Look at this\n{log}\n\n<review-comments>\nComments on lines of the current changes:\n\n[a.rs:1]\n> x\nWhy?\n</review-comments>"),
            "files": [
                {"mime": "image/png", "name": "shot.png", "data": "AAAA", "source": {"type": "inline"}},
                {"mime": "text/plain", "name": "notes.txt", "source": {"type": "uri", "uri": "file:///kept/notes.txt"}},
            ],
            "metadata": {"kuvo": {"parts": {"words": format!("Look at this\n{log}"), "pasted": [{"start": 13, "end": 13 + log.len()}], "comments": [{"file": "a.rs"}]}}},
        });
        let input = edited(original, &format!("Please look at this\n{log}"));
        assert!(
            input.text.starts_with(&format!(
                "Please look at this\n{log}\n\n<review-comments>\n"
            )),
            "{}",
            input.text
        );
        assert!(input.text.ends_with("Why?\n</review-comments>"));
        assert_eq!(
            input.files,
            vec![
                json!({"uri": "data:image/png;base64,AAAA", "name": "shot.png", "mime": "image/png"}),
                json!({"uri": "file:///kept/notes.txt", "name": "notes.txt", "mime": "text/plain"})
            ]
        );
        assert_eq!(
            parts(&input)["words"],
            format!("Please look at this\n{log}")
        );
        assert_eq!(
            parts(&input)["pasted"],
            json!([{"start": 20, "end": 20 + log.len()}])
        );
        assert_eq!(parts(&input)["comments"], json!([{"file": "a.rs"}]));
    }

    #[test]
    fn a_pasted_part_stays_where_it_was_and_one_no_longer_there_goes() {
        let before = "fix foo.rs\n\nfoo.rs";
        let pasted = json!([{"start": 12, "end": 18}]);
        assert_eq!(
            moved_pastes(Some(&pasted), before, "fix foo.rs now\n\nfoo.rs"),
            Some(vec![json!({"start": 16, "end": 22})]),
            "the pasted one, not the typed one"
        );
        assert_eq!(moved_pastes(Some(&pasted), before, "fix it"), Some(vec![]));
        let accented = "Café: über";
        let pasted = json!([{"start": 7, "end": 12}]);
        assert_eq!(
            moved_pastes(Some(&pasted), accented, "Le café: über"),
            Some(vec![json!({"start": 10, "end": 15})])
        );
    }

    #[test]
    fn with_no_words_before_the_new_ones_are_a_paragraph_ahead_of_the_blocks() {
        let original = json!({
            "text": "<from-widget>\nThe user sent this from a widget shown in this conversation (show_widget), titled:\nPicker\n</from-widget>",
            "metadata": {"kuvo": {"parts": {"words": "", "widget": "Picker"}}},
        });
        let input = edited(original, "Why?");
        assert_eq!(
            input.text,
            "Why?\n\n<from-widget>\nThe user sent this from a widget shown in this conversation (show_widget), titled:\nPicker\n</from-widget>"
        );
    }

    #[test]
    fn clearing_all_named_agents_keeps_the_phone_block() {
        let block = "<named-agents>\nAgents the user named with & in this message, by their address. Read one's conversation with read_conversation only when what the user asks needs what it knows or did, and write to it with send_message only to ask it something or hand it work; when the user only mentions one, do neither:\n- &Mira (ses_mira): bot, here\n- &Ada (ses_ada): session, here\n</named-agents>";
        let original = json!({
            "text": format!("Ask &Mira and &Ada\n\n{block}\n\n<from-phone>\nThe user sent this from Kuvo Code on their iPhone.\n</from-phone>"),
            "metadata": {"kuvo": {"parts": {"words": "Ask &Mira and &Ada", "agents": [{"name": "Mira", "session": "ses_mira"}, {"name": "Ada", "session": "ses_ada"}], "phone": true}}},
        });
        let none = edited(original, "Ask nobody");
        assert!(parts(&none).get("agents").is_none());
        assert!(!none.text.contains("<named-agents>"), "{}", none.text);
        assert_eq!(
            none.text,
            "Ask nobody\n\n<from-phone>\nThe user sent this from Kuvo Code on their iPhone.\n</from-phone>"
        );
    }

    #[test]
    fn another_agents_letter_or_a_wake_up_edited_is_yours() {
        let original = json!({
            "text": "[Message from Mira · ses_mira]\nCheck the build",
            "metadata": {"kuvo": {"parts": {"words": "Check the build", "mail": {"name": "Mira", "session": "ses_mira"}}, "wake": {"summary": "Every morning"}}, "source": "app"},
        });
        let input = edited(original, "Check the tests");
        assert_eq!(input.text, "Check the tests");
        assert!(parts(&input).get("mail").is_none());
        let metadata = input.metadata.as_ref().unwrap();
        assert!(metadata["kuvo"].get("wake").is_none());
        assert_eq!(metadata["source"], "app");
    }

    #[test]
    fn what_brings_its_own_files_or_metadata_is_left_as_it_is() {
        let original = json!({"text": "Old", "files": [{"mime": "image/png", "source": {"type": "uri", "uri": "file:///a.png"}}]});
        let mut input = Input::new(
            "msg_new".into(),
            "New".into(),
            vec![json!({"uri": "file:///b.png"})],
            Delivery::Steer,
        );
        carry_over(&original, &mut input, None);
        assert_eq!(input.files, vec![json!({"uri": "file:///b.png"})]);
        assert_eq!(input.text, "New");
    }

    #[test]
    fn a_blocks_opening_written_in_the_new_words_isnt_read_as_one() {
        let input = edited(json!({"text": "Old"}), "Say <review-comments>\nnot a block");
        assert_eq!(input.text, "Say <review-comments> \nnot a block");
    }
}
