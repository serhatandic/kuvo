//! The conversation's line of waiting messages, kept in `agent.json`.

use super::{SessionStore, read_agent, read_header, slots};
use crate::inbox::Input;
use kuvo_store::files;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::io::{self, ErrorKind};

/// The saved line and what goes with it, read and written together.
pub struct Line {
    pub inputs: Vec<Input>,
    /// What the box holds (a Stop held it): it stays in line until it's steered or let go.
    pub held: Vec<String>,
    /// The box hands what's queued over in its own order (it keeps a message or an
    /// ordering of its own): after a turn only what's steered starts by itself.
    pub in_turn: bool,
    /// Handoff tokens whose late POST must not arrive (`cancelledPromptHandoffs`).
    pub cancelled_handoffs: Map<String, Value>,
    seen: Vec<(String, String)>,
}

impl Line {
    pub fn find(&self, id: &str) -> Option<&Input> {
        self.inputs.iter().find(|input| input.id == id)
    }

    pub(crate) fn find_mut(&mut self, id: &str) -> Option<&mut Input> {
        self.inputs.iter_mut().find(|input| input.id == id)
    }

    pub fn take(&mut self, id: &str) -> Option<Input> {
        let at = self.inputs.iter().position(|input| input.id == id)?;
        Some(self.inputs.remove(at))
    }

    /// The agent took this one partway through its turn (`seenSteers`), so
    /// a handover later doesn't give it the message again.
    pub(crate) fn note_seen_steer(&mut self, provider: &str, id: &str) {
        self.seen.push((crate::accounts::Provider::slot(provider), id.to_owned()));
    }
}

#[derive(Default, Deserialize)]
struct QueueAdmission {
    #[serde(default, rename = "formatVersion")]
    version: Option<Value>,
    #[serde(default)]
    held: Vec<String>,
    #[serde(default)]
    waiting: Vec<Value>,
    #[serde(default)]
    order: Vec<String>,
}

impl SessionStore {
    /// COMPAT(2027-03-11): The resident's committed queue index decides which messages may start.
    /// The older per-agent fields remain only a projection for older readers.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub(crate) async fn admitted_line(&self, session: &str) -> io::Result<Option<(Vec<Input>, Vec<String>, bool)>> {
        let index = self.root.ends_with("agents/sessions")
            .then(|| self.root.parent().unwrap().parent().unwrap().join("run/queues.json"));
        let id = session.to_owned();
        self.edit_line(session, move |line| {
            let result = (|| {
                let canonical = match &index {
                    Some(index) => files::read(index)?.map(|bytes| {
                        serde_json::from_slice::<std::collections::BTreeMap<String, QueueAdmission>>(&bytes)
                    }).transpose()?,
                    None => None,
                };
                let (held, in_turn) = match canonical {
                    Some(mut queues) => {
                        let state = queues.remove(&id).unwrap_or_default();
                        kuvo_store::format::check_version("Conversation queue", state.version.as_ref(), 0, 1)
                            .map_err(io::Error::other)?;
                        let in_turn = !state.waiting.is_empty() || !state.held.is_empty() || !state.order.is_empty();
                        (state.held, in_turn)
                    }
                    None => (line.held.clone(), line.in_turn),
                };
                Ok::<_, io::Error>((line.inputs.clone(), held, in_turn))
            })();
            (result, false)
        }).await?.transpose()
    }

    /// What waits in the conversation's line. None when it isn't here.
    pub async fn line(&self, id: &str) -> io::Result<Option<Vec<Input>>> {
        if self.edit_pending(id) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "A message edit is being settled.",
            ));
        }
        self.edit_line(id, |line| (line.inputs.clone(), false))
            .await
    }

    /// What the box holds in the conversation's line now, and whether it hands what's queued
    /// over itself. False when it's not here, or nothing changed.
    pub async fn hold_line(&self, id: &str, held: Vec<String>, in_turn: bool) -> io::Result<bool> {
        Ok(self
            .edit_line(id, move |line| {
                let changed = line.held != held || line.in_turn != in_turn;
                line.held = held;
                line.in_turn = in_turn;
                (changed, changed)
            })
            .await?
            .unwrap_or(false))
    }

    /// Each saved change to a conversation's line, as it's on disk.
    pub fn line_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.lines.subscribe()
    }

    /// Change the saved line of a conversation that still exists, and write
    /// it to disk before returning when `change` says it changed.
    pub async fn edit_line<T: Send + 'static>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Line) -> (T, bool) + Send + 'static,
    ) -> io::Result<Option<T>> {
        let session = id.to_owned();
        let edited = self.mutate_existing_with(id, move |folder| {
            let header = read_header(folder, &session)?.ok_or(ErrorKind::NotFound)?;
            let mut agent = read_agent(folder)?;
            let inputs = match agent.get("inbox") {
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|item| serde_json::from_value(item.clone()))
                    .collect::<Result<Vec<Input>, _>>()
                    .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?,
                _ => Vec::new(),
            };
            let cancelled_handoffs = agent
                .get("cancelledPromptHandoffs")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let held = agent
                .get("inboxHeld")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let in_turn = agent.get("inboxInTurn") == Some(&Value::Bool(true));
            let mut line = Line {
                inputs,
                held,
                in_turn,
                cancelled_handoffs,
                seen: Vec::new(),
            };
            let (value, changed) = change(&mut line);
            if changed {
                agent.insert("inbox".into(), serde_json::to_value(&line.inputs)?);
                if line.held.is_empty() {
                    agent.remove("inboxHeld");
                } else {
                    agent.insert("inboxHeld".into(), serde_json::to_value(&line.held)?);
                }
                if line.in_turn {
                    agent.insert("inboxInTurn".into(), Value::Bool(true));
                } else {
                    agent.remove("inboxInTurn");
                }
                if !line.cancelled_handoffs.is_empty() {
                    agent.insert(
                        "cancelledPromptHandoffs".into(),
                        Value::Object(line.cancelled_handoffs),
                    );
                }
                if !line.seen.is_empty() {
                    let threads = slots(folder, &header, &mut agent)?;
                    for (provider, input) in line.seen {
                        let Some(slot) = threads.get_mut(&provider).and_then(Value::as_object_mut)
                        else {
                            continue;
                        };
                        // Its turn ended first, with it missed: the agent never got it.
                        if let Some(Value::Array(missed)) = slot.get_mut("missedSteers")
                            && let Some(at) = missed.iter().position(|id| id == input.as_str())
                        {
                            missed.remove(at);
                            if missed.is_empty() {
                                slot.remove("missedSteers");
                            }
                            continue;
                        }
                        let seen = slot
                            .entry("seenSteers")
                            .or_insert_with(|| Value::Array(Vec::new()));
                        if let Value::Array(seen) = seen
                            && !seen.iter().any(|id| id == input.as_str())
                        {
                            seen.push(Value::String(input));
                        }
                    }
                }
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            Ok((value, changed))
        })
        .await?;
        Ok(edited.map(|(value, changed)| {
            if changed {
                self.lines.send_modify(|count| *count = count.wrapping_add(1));
            }
            value
        }))
    }
}
