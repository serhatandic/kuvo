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
/// where the same words are in the new ones; an agent no longer named with &
/// is left out. Who it was from (another agent's letter) and a wake-up's card
/// aren't kept: the new words are yours.
fn carry_over(original: &Value, input: &mut Input) {
    if !input.files.is_empty() || input.metadata.is_some() {
        return;
    }
    let mut words = input.text.trim().to_owned();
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
    let parts = metadata
        .as_mut()
        .and_then(|metadata| metadata.get_mut("kuvo")?.get_mut("parts")?.as_object_mut());
    let mut tail = String::new();
    if let Some(parts) = parts {
        let before = parts
            .get("words")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        tail = blocks_after(text, &before).to_owned();
        let pasted = moved_pastes(parts.get("pasted"), &before, &words);
        let (kept, dropped) = named_still(parts.get("agents"), &words);
        if !dropped.is_empty() {
            tail = without_named(&tail, &dropped);
        }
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
    input.files = original["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(sent_file)
        .collect();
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

/// The agents a message named that `words` still names with & (the whole
/// name, in any case), and the sessions of those it doesn't.
fn named_still(given: Option<&Value>, words: &str) -> (Vec<Value>, Vec<String>) {
    let folded = words.to_lowercase();
    let names = |name: &str| {
        let mention = format!("&{}", name.to_lowercase());
        folded.match_indices(&mention).any(|(at, _)| {
            folded[at + mention.len()..]
                .chars()
                .next()
                .is_none_or(|next| !(next.is_alphanumeric() || next == '_' || next == '-'))
        })
    };
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for agent in given.and_then(Value::as_array).into_iter().flatten() {
        let name = agent["name"].as_str().unwrap_or_default();
        if !name.is_empty() && names(name) {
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

#[cfg(test)]
mod carry_over_tests {
    use super::*;
    use crate::inbox::Delivery;

    fn edited(original: Value, words: &str) -> Input {
        let mut input = Input::new("msg_new".into(), words.into(), Vec::new(), Delivery::Steer);
        carry_over(&original, &mut input);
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
                json!({"uri": "data:image/png;base64,AAAA", "name": "shot.png"}),
                json!({"uri": "file:///kept/notes.txt", "name": "notes.txt"})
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
    fn an_agent_no_longer_named_goes_with_its_line_and_its_block() {
        let block = "<named-agents>\nAgents the user named with & in this message, by their address. Read one's conversation with read_conversation only when what the user asks needs what it knows or did, and write to it with send_message only to ask it something or hand it work; when the user only mentions one, do neither:\n- &Mira (ses_mira): bot, here\n- &Ada (ses_ada): session, here\n</named-agents>";
        let original = json!({
            "text": format!("Ask &Mira and &Ada\n\n{block}\n\n<from-phone>\nThe user sent this from Kuvo Code on their iPhone.\n</from-phone>"),
            "metadata": {"kuvo": {"parts": {"words": "Ask &Mira and &Ada", "agents": [{"name": "Mira", "session": "ses_mira"}, {"name": "Ada", "session": "ses_ada"}], "phone": true}}},
        });
        let one = edited(original.clone(), "Ask &mira and &Adam");
        assert_eq!(
            parts(&one)["agents"],
            json!([{"name": "Mira", "session": "ses_mira"}]),
            "Mira still named; Adam isn't Ada"
        );
        assert!(
            one.text.contains("- &Mira (ses_mira)") && !one.text.contains("ses_ada"),
            "{}",
            one.text
        );
        assert!(one.text.ends_with("</from-phone>"));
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
        carry_over(&original, &mut input);
        assert_eq!(input.files, vec![json!({"uri": "file:///b.png"})]);
        assert_eq!(input.text, "New");
    }

    #[test]
    fn a_blocks_opening_written_in_the_new_words_isnt_read_as_one() {
        let input = edited(json!({"text": "Old"}), "Say <review-comments>\nnot a block");
        assert_eq!(input.text, "Say <review-comments> \nnot a block");
    }
}
