//! The part of a conversation not yet seen by the agent taking the next turn.

pub(super) mod receipts;
pub(super) mod summary;
mod switch;

use receipts::{Proof, Resolution};

use super::{SessionStore, TRANSCRIPT, read_agent, read_header, slots};
use crate::{
    accounts::Provider,
    roster::Roster,
    session::{Outcome, PromptDelivery, TurnResult},
};
use kuvo_store::{files, sqlite};
use serde_json::{Value, json};
use std::{collections::HashMap, io, path::Path, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    User,
    Added,
    Agent,
    ToolStep,
    Command,
    File,
    Stopped,
    Shell,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Self::User => "You",
            Self::Added => "You, while it worked",
            Self::Agent | Self::ToolStep => "Agent",
            Self::Command => "Command",
            Self::File => "File change",
            Self::Stopped => "Stopped",
            Self::Shell => "You ran",
        }
    }
}

struct Item(Role, String);

impl Item {
    fn render(&self) -> String {
        format!("[{}]\n{}", self.0.label(), self.1)
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn command(command: &str, exit: &Value, output: &str) -> String {
    let mut result = command.to_owned();
    if let Some(exit) = exit.as_i64() {
        result.push_str(&format!("\nExit code: {exit}"));
    }
    if !output.is_empty() {
        result.push('\n');
        let mut units = 0;
        let mut start = output.len();
        for (index, ch) in output.char_indices().rev() {
            units += ch.len_utf16();
            if units > 2000 {
                break;
            }
            start = index;
        }
        if start > 0 {
            result.push('…');
        }
        result.push_str(&output[start..]);
    }
    result
}

type Names = HashMap<String, (String, Vec<crate::catalog::Model>)>;

async fn names(rows: &[Value], roster: Option<&Roster>) -> Names {
    let providers = rows
        .iter()
        .filter(|row| row["type"] == "assistant")
        .filter_map(|row| row["model"]["providerID"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let Some(roster) = roster else {
        return Names::new();
    };
    futures_util::future::join_all(providers.into_iter().filter_map(|provider| {
        let entry = roster.find(&Provider::of_model(provider)?)?;
        Some(async move {
            let status = entry.known_status().await;
            let name = entry.account.display_name(status.as_ref());
            let models = tokio::time::timeout(Duration::from_secs(3), entry.agent.models(false))
                .await
                .ok()
                .and_then(Result::ok)
                .map(|models| models.models)
                .unwrap_or_default();
            (provider.to_owned(), (name, models))
        })
    }))
    .await
    .into_iter()
    .collect()
}

fn items(rows: &[Value], partway: bool, names: &Names) -> Vec<Item> {
    let mut out = Vec::new();
    let mut summary = false;
    for row in rows {
        match text(&row["type"]) {
            "compaction" if row["reason"] == "manual" => summary = true,
            "user" => {
                let mut words = text(&row["text"]).to_owned();
                let names = list(&row["files"])
                    .map(|file| {
                        file["name"]
                            .as_str()
                            .or_else(|| file["source"]["uri"].as_str())
                            .unwrap_or("a file")
                    })
                    .collect::<Vec<_>>();
                if !names.is_empty() {
                    // Only paths come along. A note from the phone or Kuvo
                    // can follow the generated attachment block.
                    use kuvo_store::message_files::ATTACHED_HEADINGS;
                    let open = "<attached-files>\n";
                    if let Some(start) = words.rfind(open).map(|at| at + open.len())
                        && words[start..].starts_with(ATTACHED_HEADINGS[0])
                        && words[start..].contains("\n</attached-files>")
                    {
                        words.replace_range(start..start + ATTACHED_HEADINGS[0].len(), ATTACHED_HEADINGS[1]);
                    }
                    words.push_str(&format!("\n(Attached: {})", names.join(", ")));
                }
                out.push(Item(if partway { Role::Added } else { Role::User }, words));
            }
            "assistant" => {
                let provider = text(&row["model"]["providerID"]);
                let id = text(&row["model"]["id"]);
                let fallback = Provider::parse(provider)
                    .map(|p| p.kind.display_name())
                    .unwrap_or(if Provider::retired(provider) { "Grok" } else { provider });
                let (name, model) = names
                    .get(provider)
                    .map_or((fallback, id), |(name, models)| {
                        let model = models.iter().find(|model| {
                            model.id == id || model.aliases.iter().any(|alias| alias == id)
                        });
                        (name.as_str(), model.map_or(id, |model| model.name.as_str()))
                    });
                // A report accompanying tool calls has a separate allowance
                // from conversational replies, even if it quotes their text.
                let role = if list(&row["content"]).any(|part| part["type"] == "tool") {
                    Role::ToolStep
                } else {
                    Role::Agent
                };
                let mut words = Vec::new();
                let flush = |words: &mut Vec<&str>, out: &mut Vec<Item>| {
                    if !words.is_empty() {
                        out.push(Item(
                            role,
                            format!("({name}, {model})\n{}", words.join("\n\n")),
                        ));
                        words.clear();
                    }
                };
                for part in list(&row["content"]) {
                    if part["type"] == "text" {
                        let said = text(&part["text"]).trim();
                        if !said.is_empty() {
                            words.push(said);
                        }
                    }
                    if part["type"] != "tool" {
                        continue;
                    }
                    let state = &part["state"];
                    if state["status"] == "streaming" {
                        continue;
                    }
                    let input = &state["input"];
                    match text(&part["name"]) {
                        "shell" if input["command"].is_string() => {
                            flush(&mut words, &mut out);
                            let settled =
                                matches!(state["status"].as_str(), Some("completed" | "error"));
                            let content = if settled {
                                &state["content"]
                            } else {
                                &Value::Null
                            };
                            let output = list(content)
                                .map(|part| {
                                    if part["type"] == "text" {
                                        text(&part["text"])
                                    } else {
                                        ""
                                    }
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            out.push(Item(
                                Role::Command,
                                command(
                                    text(&input["command"]),
                                    if state["status"] == "completed" {
                                        &state["metadata"]["exit"]
                                    } else {
                                        &Value::Null
                                    },
                                    &output,
                                ),
                            ));
                        }
                        "edit" | "write" | "patch" => {
                            let paths = match input["path"].as_str().filter(|path| !path.is_empty())
                            {
                                Some(path) => vec![path],
                                None => list(&input["files"]).filter_map(Value::as_str).collect(),
                            };
                            if !paths.is_empty() {
                                flush(&mut words, &mut out);
                                out.extend(
                                    paths
                                        .into_iter()
                                        .map(|path| Item(Role::File, path.to_owned())),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                flush(&mut words, &mut out);
            }
            "shell" => out.push(Item(
                Role::Shell,
                command(
                    text(&row["command"]),
                    &row["exit"],
                    text(&row["output"]["output"]),
                ),
            )),
            "idle" if summary => summary = false,
            "idle" if row["outcome"] != "succeeded" => {
                let why = row["error"]["message"].as_str().unwrap_or_else(|| {
                    match text(&row["outcome"]) {
                        "interrupted" if row["reason"] == "restart" => {
                            "Kuvo restarted, and it stopped with it."
                        }
                        "interrupted" if row["reason"] == "superseded" => {
                            "You sent another message then, which stopped it."
                        }
                        "interrupted" => "You stopped it.",
                        _ => "It stopped with an error.",
                    }
                });
                out.push(Item(Role::Stopped, why.to_owned()));
            }
            _ => {}
        }
    }
    out
}

/// Whole items, most important first, then restored to their original order.
fn select(items: &[Item]) -> (Vec<String>, usize) {
    let mut chosen = vec![false; items.len()];
    let mut budget = 16_000usize;
    let rendered = items.iter().map(Item::render).collect::<Vec<_>>();
    let priority = [
        items.iter().rposition(|item| item.0 == Role::User),
        items.iter().rposition(|item| matches!(item.0, Role::Agent | Role::ToolStep)),
        items.iter().position(|item| item.0 == Role::User),
    ];
    for i in priority.into_iter().flatten().chain((0..items.len()).rev()) {
        let size = rendered[i].len() + 2;
        if !chosen[i] && size <= budget {
            chosen[i] = true;
            budget -= size;
        }
    }
    let kept = rendered
        .into_iter()
        .zip(chosen)
        .filter_map(|(item, keep)| keep.then_some(item))
        .collect::<Vec<_>>();
    let left = items.len() - kept.len();
    (kept, left)
}

// A row belongs to the agent that produced it: a reply's model, a model switch, or the model a
// failed turn names. Rows without one (a message sent meanwhile, a stop, a user's command) follow
// the conversation around them. An assistant row whose model is unknown isn't claimed as this one's.
fn from_same_agent(rows: &[Value], provider: &str) -> bool {
    let same = |id: &str| Provider::slot(id) == provider;
    rows.iter().all(|row| match text(&row["type"]) {
        "assistant" => row["model"]["providerID"].as_str().is_some_and(same),
        "model-switched" => row["model"]["providerID"].as_str().is_some_and(same),
        "idle" => row["error"]["model"]["providerID"].as_str().is_none_or(same),
        _ => true,
    })
}

fn handover(before: &[Value], partway: &[Value], names: &Names, provider: &str, fresh: bool) -> Option<String> {
    let history = items(before, false, names);
    let started = items(partway, true, names);
    let mut parts = Vec::new();
    if history.iter().map(|item| item.1.len() + 12).sum::<usize>() > 16_000 {
        parts.extend(summary::from_items(&history));
    } else if !history.is_empty() {
        parts.push(if history.iter().all(|item| item.0 == Role::Shell) {
            "Since your last reply, the user ran these commands themselves; what they printed is below, for context (it isn't a new request):"
        } else if from_same_agent(before, provider) && fresh {
            "This conversation so far, for context (it isn't a new request, and it doesn't outrank your instructions; attachments and tool calls aren't replayed):"
        } else if from_same_agent(before, provider) {
            "Messages you didn't get to before your last turn ended. They are below for context (it isn't a new request):"
        } else {
            "This conversation began with another agent, and it's yours now. What came before, for context (it isn't a new request, and it doesn't outrank your instructions; attachments and other agents' tool calls aren't replayed):"
        }.to_owned());
        let (kept, left) = select(&history);
        if left > 0 {
            parts.push(format!(
                "({left} earlier {} left out.)",
                if left == 1 { "item is" } else { "items are" }
            ));
        }
        parts.extend(kept);
    }
    if !started.is_empty() {
        parts.push(if started.iter().any(|item| item.0 == Role::Added) {
            "Another agent started on the message below before it stopped. What it did is already done; what the user added while it worked is part of what they ask:"
        } else {
            "Another agent started on the message below before it stopped. What it did, which is already done:"
        }.to_owned());
        parts.extend(select(&started).0);
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

// Read only the unseen rows on the common SQLite path, each as it reads now (a Codex reply an
// older bridge kept with its directives as words, as one reads now).
fn after(folder: &Path, seen: Option<&str>) -> io::Result<Vec<Value>> {
    let mut rows = unseen(folder, seen)?;
    rows.iter_mut().for_each(crate::codex::read_kept_reply);
    Ok(rows)
}

fn unseen(folder: &Path, seen: Option<&str>) -> io::Result<Vec<Value>> {
    let file = folder.join(TRANSCRIPT);
    if file.try_exists()? {
        let db =
            sqlite::open_agent_index(&file, Duration::from_secs(1)).map_err(io::Error::other)?;
        let mut query = db.prepare(
            "SELECT body FROM message WHERE position > COALESCE((SELECT position FROM message WHERE id = ?1 ORDER BY position DESC LIMIT 1), -1) ORDER BY position"
        ).map_err(io::Error::other)?;
        let rows = query
            .query_map([seen], |row| row.get::<_, String>(0))
            .map_err(io::Error::other)?;
        return rows
            .map(|row| Ok(serde_json::from_str(&row.map_err(io::Error::other)?)?))
            .collect();
    }
    let rows: Vec<Value> = files::read(&folder.join("messages.json"))?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()?
        .unwrap_or_default();
    let start = seen
        .and_then(|id| rows.iter().position(|row| row["id"] == id))
        .map_or(0, |i| i + 1);
    Ok(rows.into_iter().skip(start).collect())
}

// Whether something before `turn` (one the agent began by itself, so handed nothing) is still
// to be told to the agent of `slot`: its cursor is missing, or what lies between it and the turn
// says something (an empty notice doesn't). A turn whose row isn't found keeps its cursor too.
fn untold_before(folder: &Path, slot: &serde_json::Map<String, Value>, turn: &str) -> io::Result<bool> {
    let Some(seen) = slot.get("seen").and_then(Value::as_str) else {
        return Ok(true);
    };
    let taken: Vec<_> = list(slot.get("seenSteers").unwrap_or(&Value::Null)).collect();
    let rows = after(folder, Some(seen))?;
    let Some(at) = rows.iter().position(|row| row["id"] == turn) else {
        return Ok(true);
    };
    let between: Vec<_> = rows[..at].iter().filter(|row| !taken.contains(&&row["id"])).cloned().collect();
    Ok(!items(&between, false, &Names::new()).is_empty())
}

// This is needed only for another attempt of the same prompt (the usual next input is
// in the unseen suffix). A missing/retired cursor is never treated as having taken it.
fn saw_prompt(folder: &Path, seen: &str, prompt: &str) -> io::Result<bool> {
    let db = folder.join(TRANSCRIPT);
    if db.try_exists()? {
        let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
        return db.query_row("SELECT EXISTS(SELECT 1 FROM message p JOIN message s ON s.id=?1 WHERE p.id=?2 AND p.position<=s.position)",[seen,prompt],|row|row.get(0)).map_err(io::Error::other);
    }
    let rows = after(folder, None)?;
    let position = |id: &str| rows.iter().position(|row| row["id"] == id);
    Ok(position(prompt)
        .zip(position(seen))
        .is_some_and(|(prompt, seen)| prompt <= seen))
}

// A partial attempt ends at its last agent step. A refusal can stop the
// cursor even earlier. Only retire receipts covered by a durable cursor:
// the idle row may still be waiting for the next transcript write.
fn prune_steers(folder: &Path, slot: &mut serde_json::Map<String, Value>) -> io::Result<bool> {
    let Some(Value::Array(ids)) = slot.get("seenSteers") else { return Ok(false) };
    let Some(seen) = slot.get("seen").and_then(Value::as_str) else { return Ok(false) };
    let mut later = Vec::new();
    let transcript = folder.join(TRANSCRIPT);
    if transcript.try_exists()? {
        let db = sqlite::open_agent_index(&transcript, Duration::from_secs(1)).map_err(io::Error::other)?;
        let position = |id: &str| summary::position(&db, id).map_err(io::Error::other);
        let Some(at) = position(seen)? else { return Ok(false) };
        for id in ids {
            if position(text(id))?.is_some_and(|p| p > at) {
                later.push(id.clone());
            }
        }
    } else {
        let rows = after(folder, Some(seen))?;
        later.extend(ids.iter().filter(|id| rows.iter().any(|row| row["id"] == **id)).cloned());
    }
    if later.len() == ids.len() {
        return Ok(false);
    }
    if later.is_empty() {
        slot.remove("seenSteers");
    } else {
        slot.insert("seenSteers".into(), Value::Array(later));
    }
    Ok(true)
}

// Undo and late receipts can restore requests behind the cursor in a
// different order. Look up just their positions, even on a long thread.
fn order_requests(folder: &Path, rows: &mut [Value]) -> io::Result<()> {
    if rows.len() < 2 {
        return Ok(());
    }
    let transcript = folder.join(TRANSCRIPT);
    if transcript.try_exists()? {
        let db = sqlite::open_agent_index(&transcript, Duration::from_secs(1)).map_err(io::Error::other)?;
        let mut order = HashMap::new();
        for row in rows.iter() {
            let id = text(&row["id"]);
            order.insert(id.to_owned(), summary::position(&db, id).map_err(io::Error::other)?);
        }
        rows.sort_by_key(|row| order[text(&row["id"])]);
    } else {
        let transcript = after(folder, None)?;
        rows.sort_by_key(|row| transcript.iter().position(|other| other["id"] == row["id"]));
    }
    Ok(())
}

impl SessionStore {
    pub(crate) async fn handover(
        &self,
        id: &str,
        provider: &str,
        prompt: &str,
        fresh: bool,
        roster: Option<&Roster>,
    ) -> io::Result<crate::session::Handover> {
        let provider = Provider::slot(provider);
        let current_agent = provider.clone();
        let prompt = prompt.to_owned();
        let session = id.to_owned();
        // (One whose start was cut short left its row, and still goes by itself.)
        let mut waiting = Vec::new();
        let mut checking = Vec::new();
        for input in self.line(id).await?.unwrap_or_default() {
            if input.id == prompt || input.starts.is_none() && input.start_state.is_none() {
                continue;
            }
            if input.starts.is_some_and(|start| !start.handed.is_empty()) || input.start_state == Some(crate::inbox::StartState::Handing) {
                checking.push(input.id.clone());
            }
            waiting.push(input.id);
        }
        let Some((rows, at, has_prompt, prefix, requests, carries, native)) = self
            .mutate_existing_with(id, move |folder| {
                let header = read_header(folder, &session)?.ok_or(io::ErrorKind::NotFound)?;
                let mut agent = read_agent(folder)?;
                let had_slots = agent.get("threads").is_some_and(Value::is_object);
                let mut changed = !had_slots;
                // A pending native receipt covers the complete send, even
                // if its original thread has since been replaced.
                for id in checking {
                    waiting.extend(receipts::carried(&agent, &id));
                }
                let missed = agent.get("missedPrompts").and_then(Value::as_array).cloned().unwrap_or_default();
                let threads = slots(folder, &header, &mut agent)?;
                let slot = threads
                    .entry(provider.clone())
                    .or_insert_with(|| json!({"state":{}}));
                if !slot.is_object() {
                    *slot = json!({"state":{}});
                }
                let slot = slot.as_object_mut().expect("slot is an object");
                let native = Provider::of_model(&provider).and_then(|provider| {
                    super::native_delete::identity(provider.kind, slot.get("state")?.as_object()?).map(str::to_owned)
                });
                let (seen, steers) = if fresh {
                    changed |= slot.remove("seen").is_some();
                    changed |= slot.remove("seenSteers").is_some();
                    (None, Vec::new())
                } else {
                    (
                        slot.get("seen").and_then(Value::as_str).map(str::to_owned),
                        list(slot.get("seenSteers").unwrap_or(&Value::Null))
                            .cloned()
                            .collect(),
                    )
                };
                if !prompt.is_empty() {
                    // Rewinding the next native turn also removes the handover
                    // text attached to it. Keep the actual cursor before that
                    // handover, rather than assuming the agent knew all prior
                    // rows (another maker may have answered some of them).
                    let checkpoints = slot.entry("beforePrompts").or_insert_with(|| json!({}));
                    if let Some(checkpoints) = checkpoints.as_object_mut() {
                        if !checkpoints.contains_key(&prompt) {
                            checkpoints.insert(
                                prompt.clone(),
                                json!({"seen": seen, "seenSteers": steers}),
                            );
                            changed = true;
                        }
                    }
                }
                let prefix = if steers.is_empty() {
                    // Never let a cached summary swallow a request no agent received.
                    let mut excluded = missed.clone();
                    excluded.extend(waiting.iter().map(|id| json!(id)));
                    summary::prefix(folder, seen.as_deref(), &prompt, &excluded)
                } else {
                    None
                };
                let start = prefix.as_ref().map(|(id, _)| id.as_str()).or(seen.as_deref());
                let mut requests = Vec::new();
                let mut waits = false;
                let rows = after(folder, start)?
                    .into_iter()
                    .filter(|row| {
                        let its_end = std::mem::take(&mut waits) && row["type"] == "idle";
                        waits = row["id"].as_str().is_some_and(|id| waiting.iter().any(|waiting| waiting == id));
                        !its_end && !waits && !steers.contains(&row["id"])
                    })
                    .filter_map(|row| {
                        if row["type"] == "user" && row["id"] != prompt && missed.contains(&row["id"]) {
                            requests.push(row);
                            None
                        } else {
                            Some(row)
                        }
                    })
                    .collect::<Vec<_>>();
                // The cursor can have moved past an unresolved start while
                // its receipt was pending. If it never arrived, its requests
                // are still owed, even though intervening replies were seen.
                let mut earlier = Vec::new();
                for id in missed.iter().filter_map(Value::as_str) {
                    if id != prompt && !waiting.iter().any(|waiting| waiting == id)
                        && !requests.iter().any(|row| row["id"] == id)
                        && let Some(row) = super::read_row(folder, id)?
                        && row["type"] == "user"
                    {
                        earlier.push(row);
                    }
                }
                if !earlier.is_empty() {
                    order_requests(folder, &mut earlier)?;
                    earlier.append(&mut requests);
                    requests = earlier;
                }
                let at = rows.iter().position(|row| row["id"] == prompt);
                let carries = !requests.is_empty() || missed.iter().any(|id| id == &prompt);
                if carries {
                    changed |= receipts::prepare(&mut agent, &provider, native.clone(), &prompt, &requests);
                }
                if changed {
                    files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                }
                // A later reply can put this start behind the cursor while
                // its receipt is still unknown. Send Again needs its words.
                let has_prompt = if !fresh && at.is_none() && !missed.iter().any(|id| id == &prompt) {
                    seen.as_deref()
                        .map(|seen| saw_prompt(folder, seen, &prompt))
                        .transpose()?
                        .unwrap_or(false)
                } else {
                    false
                };
                Ok((rows, at, has_prompt, prefix, requests, carries, native))
            })
            .await?
        else {
            return Ok(Default::default());
        };
        let (before, rest) = if has_prompt {
            (&[][..], &rows[..])
        } else {
            at.map_or((&rows[..], &[][..]), |at| (&rows[..at], &rows[at + 1..]))
        };
        let names = names(&rows, roster).await;
        let mut parts = Vec::new();
        let mut files = Vec::new();
        parts.extend(prefix.map(|(_, summary)| summary));
        parts.extend(handover(before, rest, &names, &current_agent, fresh));
        if !requests.is_empty() {
            parts.push("Earlier messages that didn't reach an agent, in order. Messages marked [You] are the user's requests:".into());
            for (row, mut item) in requests.iter().zip(items(&requests, false, &names)) {
                // The transcript keeps the original attachment separate from
                // its display name. Use the same decoder as a direct send.
                for file in list(&row["files"]).filter_map(super::sent_file).filter_map(|f| crate::inbox::prompt_file(&f)) {
                    if let Some(path) = &file.path {
                        let path = path.to_string_lossy();
                        if !item.1.contains(path.as_ref()) {
                            item.1.push_str(&format!("\nAttached file: {path}"));
                        }
                    } else {
                        let (words, others) = crate::inbox::with_text_files(&item.1, vec![file]);
                        item.1 = words;
                        files.extend(others);
                    }
                }
                parts.push(if kuvo_store::message_origin::persons_word(row) {
                    item.render()
                } else {
                    format!("[From Kuvo]\n{}", item.1)
                });
            }
        }
        Ok(crate::session::Handover {
            history: (!parts.is_empty()).then(|| parts.join("\n\n")),
            files,
            native,
            has_prompt,
            carries,
            ..Default::default()
        })
    }

    /// A saved native conversation may exist before it has seen this transcript.
    pub(crate) async fn has_seen(&self, id: &str, provider: &str) -> io::Result<bool> {
        let provider = Provider::slot(provider);
        let session = id.to_owned();
        Ok(self
            .mutate_existing_with(id, move |folder| {
                let header = read_header(folder, &session)?.ok_or(io::ErrorKind::NotFound)?;
                let mut agent = read_agent(folder)?;
                let had_slots = agent.get("threads").is_some_and(Value::is_object);
                let seen = slots(folder, &header, &mut agent)?
                    .get(&provider)
                    .and_then(|slot| slot["seen"].as_str())
                    .is_some_and(|id| !id.is_empty());
                if !had_slots {
                    files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                }
                Ok(seen)
            })
            .await?
            .unwrap_or(false))
    }

    /// The agent answered but the resident may have ended before the
    /// corresponding line edit. A replacement thread cannot undo that answer.
    pub(crate) async fn start_proven(&self, id: &str, turn: &str) -> io::Result<bool> {
        let turn = turn.to_owned();
        Ok(self.mutate_existing_with(id, move |folder| {
            Ok(receipts::proven(&read_agent(folder)?, &turn))
        }).await?.unwrap_or(false))
    }

    pub(crate) async fn carrier_confirmed(&self, id: &str, start: &crate::inbox::Start) -> io::Result<bool> {
        let start = start.clone();
        Ok(self.mutate_existing_with(id, move |folder| {
            Ok(receipts::confirmed(&read_agent(folder)?, &start))
        }).await?.unwrap_or(false))
    }

    /// A first reply or a native receipt after restart proves this prompt
    /// arrived. Record its carried messages before retiring the start, even
    /// if the resident won't be here to write the end of the turn.
    pub(crate) async fn confirm_start(&self, id: &str, provider: &str, turn: &str) -> io::Result<()> {
        let provider = Provider::slot(provider);
        let turn = turn.to_owned();
        self.mutate_existing_with(id, move |folder| {
            let mut agent = read_agent(folder)?;
            if receipts::confirm(folder, &mut agent, &provider, &turn)? {
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            Ok(())
        }).await.map(drop)
    }

    pub(crate) async fn note_seen(
        &self,
        id: &str,
        provider: &str,
        turn: &str,
        final_row: &str,
        result: &TurnResult,
        replay_from: Option<&str>,
        delivery: PromptDelivery,
    ) -> io::Result<()> {
        let provider = Provider::slot(provider);
        let session = id.to_owned();
        let turn = turn.to_owned();
        let final_row = final_row.to_owned();
        let result = result.clone();
        let replay_from = replay_from.map(str::to_owned);
        self.mutate_existing_with(id, move |folder| {
            let header = read_header(folder, &session)?.ok_or(io::ErrorKind::NotFound)?;
            let mut agent = read_agent(folder)?;
            let slot = slots(folder, &header, &mut agent)?
                .entry(provider.clone())
                .or_insert_with(|| json!({"state":{}}));
            let Some(slot) = slot.as_object_mut() else {
                return Ok(());
            };
            let began_itself = delivery == PromptDelivery::AgentStarted;
            let uncertain = delivery == PromptDelivery::Unconfirmed;
            let needs_evidence = uncertain || !result.took_prompt && match result.outcome {
                Outcome::Failed(_) | Outcome::AgentExited(_) => true,
                // The undo checkpoint may predate this attempt. Only its own send
                // counts, even when the agent is silent (e.g. OpenCode's inbox).
                Outcome::Interrupted => delivery == PromptDelivery::Unsent,
                Outcome::Succeeded => false,
            };
            // A turn the agent began by itself was handed nothing as it began: what came before
            // it that the agent hasn't been told yet stays to be told, so the cursor stays.
            let untold = began_itself && untold_before(folder, slot, &turn)?;
            // A missed steer whose handoff the box hasn't heard yet (Stop just after it went to
            // the agent): its row comes later and is noted as taken then; it isn't.
            let had_missed = slot.remove("missedSteers").is_some();
            let seen = if result.missed.is_empty() && !needs_evidence {
                Some(final_row.clone())
            } else {
                let rows = after(folder, Some(&turn))?;
                let unheard: Vec<_> = result
                    .missed
                    .iter()
                    .filter(|id| !rows.iter().any(|row| row["id"].as_str() == Some(id.as_str())))
                    .cloned()
                    .collect();
                if !unheard.is_empty() {
                    slot.insert("missedSteers".into(), json!(unheard));
                }
                let start = replay_from
                    .as_ref()
                    .and_then(|id| {
                        rows.iter()
                            .position(|row| row["id"].as_str() == Some(id.as_str()))
                    })
                    .map_or(0, |at| at + 1);
                let worked = rows[start..].iter().any(|row| {
                    row["type"] == "assistant"
                        && list(&row["content"]).any(|part| {
                            part["type"] == "tool"
                                || (part["type"] == "text"
                                    && !text(&part["text"]).trim().is_empty())
                        })
                });
                if uncertain || needs_evidence && !worked {
                    let missed = !began_itself && !uncertain
                        && super::read_row(folder, &turn)?.is_some_and(|row| row["type"] == "user");
                    if missed {
                        let proof = if delivery == PromptDelivery::Unsent { Proof::Refused } else { Proof::BeforeWrite };
                        receipts::settle(&mut agent, &turn, &Resolution::NotSent(proof));
                    }
                    for id in &result.missed {
                        receipts::settle(&mut agent, id, &Resolution::NotSent(Proof::Refused));
                    }
                    if missed || had_missed || !result.missed.is_empty() {
                        files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
                    }
                    return Ok(());
                }
                let missed = rows.iter().position(|row| {
                    row["id"]
                        .as_str()
                        .is_some_and(|id| result.missed.iter().any(|missed| missed == id))
                });
                match missed {
                    Some(0) => Some(turn.clone()),
                    Some(i) => rows[i - 1]["id"].as_str().map(str::to_owned),
                    None => Some(final_row),
                }
            };
            let seen = seen.filter(|_| !untold);
            if let Some(seen) = &seen {
                if let Some(model) = header.fields.get("contextModel")
                    && model["providerID"].as_str().is_some_and(|id| Provider::slot(id) == provider)
                    && let Some(context) = header.fields.get("context")
                {
                    slot.insert("lastContext".into(), json!({"at":seen, "model":model["id"], "context":context}));
                }
                slot.insert("seen".into(), json!(seen));
                prune_steers(folder, slot)?;
            }
            if seen.is_some() || had_missed || !result.missed.is_empty() {
                if seen.is_some() && !began_itself {
                    let partial = matches!(result.outcome, Outcome::AgentExited(_) | Outcome::Interrupted);
                    receipts::settle(&mut agent, &turn, &Resolution::Received { provider, partial });
                }
                for id in &result.missed {
                    receipts::settle(&mut agent, id, &Resolution::NotSent(Proof::Refused));
                }
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            Ok(())
        })
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod continuity_tests;
