//! The conversation's line of waiting messages, and what goes with it.

pub(super) mod kept;

use super::{SessionStore, read_header};
use crate::inbox::{Delivery, Input, Left, Start, StartState};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::{self, ErrorKind};

/// The line and what goes with it, read and written together. Its JSON is how `agent.json` keeps
/// it for a Kuvo without the database, and in what a move carries.
#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct Line {
    #[serde(rename = "inbox")]
    pub inputs: Vec<Input>,
    /// What the box holds (a Stop held it): it stays in line until it's steered or let go.
    #[serde(rename = "inboxHeld", skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<String>,
    /// The box hands what's queued over in its own order (it keeps a message or an
    /// ordering of its own): after a turn only what's steered starts by itself.
    #[serde(rename = "inboxInTurn", skip_serializing_if = "std::ops::Not::not")]
    pub in_turn: bool,
    /// Handoff tokens whose late POST must not arrive.
    #[serde(rename = "cancelledPromptHandoffs", skip_serializing_if = "Map::is_empty")]
    pub cancelled_handoffs: Map<String, Value>,
    /// What a subagent's turns took and never read: in its conversation, and given again to its
    /// next turn, which nothing else tells what came before.
    #[serde(rename = "unreadInputs", skip_serializing_if = "Vec::is_empty")]
    unread: Vec<Input>,
    /// The message the turn under way starts with, out of the line, until its agent has it. A
    /// restart in between puts it back.
    #[serde(skip_serializing_if = "Option::is_none")]
    starting: Option<Input>,
    /// Completions the line had before the database, or admitted in this change. (Each has its row
    /// there, and its place in the file only where that's still kept.)
    #[serde(rename = "nativeCompletionAdmissions", skip_serializing)]
    completions: Vec<String>,
    /// Those that left it for the conversation, in this change.
    #[serde(skip)]
    sent: Vec<String>,
    #[serde(skip)]
    seen: Vec<(String, String)>,
    #[serde(skip)]
    child: bool,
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

    /// The turn `turn` starts with was stopped: no restart begins it again.
    pub(crate) fn stop_start(&mut self, turn: &str) -> bool {
        let starting = self.settle_start(turn);
        let waiting = self.find_mut(turn).is_some_and(|input| {
            input.held &= input.starts.is_none();
            input.starts.take().is_some()
        });
        starting || waiting
    }

    /// What became of the message `turn` starts with is known: its conversation has it.
    fn settle_start(&mut self, turn: &str) -> bool {
        let settled = self.starting.take_if(|starting| starting.id == turn);
        self.sent.extend(settled.as_ref().map(|input| input.id.clone()));
        settled.is_some()
    }

    /// The message a turn was starting with is at the line's front again: to begin again where its
    /// agent never had it, else with its handoff to be settled.
    fn take_start_back(&mut self) {
        if let Some(mut input) = self.starting.take()
            && self.find(&input.id).is_none()
        {
            input.keep_for_next();
            let handed = input.starts.as_ref().is_some_and(|start| !start.handed.is_empty());
            input.start_state = handed.then_some(StartState::Handing);
            self.inputs.insert(0, input);
        }
    }

    /// Nothing in the line is to begin by itself any more.
    pub(crate) fn stop_starts(&mut self) -> bool {
        let turn = self.starting.as_ref().map(|starting| starting.id.clone());
        let mut changed = turn.is_some_and(|turn| self.settle_start(&turn));
        for input in &mut self.inputs {
            changed |= input.starts.take().is_some();
        }
        changed
    }

    /// The agent took this one partway through its turn (`seenSteers`), so
    /// a handover later doesn't give it the message again.
    pub(crate) fn note_seen_steer(&mut self, provider: &str, id: &str) {
        self.seen.push((crate::accounts::Provider::slot(provider), id.to_owned()));
    }

    /// `id` leaves the line, noted as it left. Whether it was still in it.
    pub(crate) fn leave(&mut self, id: &str, how: &Left) -> bool {
        let Some(input) = self.take(id) else { return false };
        match how {
            Left::Read(agent) => {
                self.note_seen_steer(agent, id);
                self.sent.push(id.to_owned());
            }
            // (Any other conversation's agent is told what came after its last reply.)
            Left::Unread if self.child => self.unread.push(input),
            // (Unless its turn was stopped meanwhile.)
            Left::Starts(agent) if input.starts.is_some() => {
                let starts = Some(Start { agent: agent.clone(), handed: Vec::new() });
                self.starting = Some(Input { starts, ..input });
            }
            Left::Starts(_) | Left::Unread | Left::Began => self.sent.push(id.to_owned()),
        }
        true
    }
}

#[derive(Default, Deserialize)]
struct QueueAdmission {
    #[serde(default, rename = "formatVersion")]
    version: Option<Value>,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    held: Vec<String>,
    #[serde(default)]
    waiting: Vec<Value>,
    #[serde(default)]
    order: Vec<String>,
}

impl SessionStore {
    pub(crate) async fn admitted_line(&self, session: &str) -> io::Result<Option<(Vec<Input>, Vec<String>, bool)>> {
        self.edit_admitted_line(session, |line, held, in_turn, _| {
            ((line.inputs.clone(), held, in_turn), false)
        }).await
    }

    /// Earlier residents promoted the whole line to steers on handover. Only undo
    /// that for messages with a saved queue position and no start or handoff.
    pub(crate) async fn restore_admission(&self, session: &str) -> io::Result<Option<(Vec<Input>, Vec<String>)>> {
        self.edit_admitted_line(session, |line, held, _, order| {
            let mut changed = false;
            for input in &mut line.inputs {
                if input.held && input.delivery == Delivery::Steer
                    && !input.send_now && input.start_state.is_none() && input.starts.is_none()
                    && input.steer_receipt.is_none() && order.contains(&input.id)
                {
                    input.delivery = Delivery::Queue;
                    input.held = false;
                    changed = true;
                }
            }
            ((line.inputs.clone(), held), changed)
        }).await
    }

    /// COMPAT(2027-03-11): The resident's committed queue index decides which messages may start.
    /// The older per-agent fields remain only a projection for older readers.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub(crate) async fn edit_admitted_line<T: Send + 'static>(
        &self,
        session: &str,
        edit: impl FnOnce(&mut Line, Vec<String>, bool, &[String]) -> (T, bool) + Send + 'static,
    ) -> io::Result<Option<T>> {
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
                let (held, in_turn, order) = match canonical {
                    Some(mut queues) => {
                        let state = queues.remove(&id).unwrap_or_default();
                        kuvo_store::format::check_version("Conversation queue", state.version.as_ref(), 0, 1)
                            .map_err(io::Error::other)?;
                        // A paused queue can consist entirely of ordinary inbox messages.
                        // Only a selected steer may start when the running turn ends.
                        let in_turn = state.paused || !state.waiting.is_empty()
                            || !state.held.is_empty() || !state.order.is_empty();
                        // Stop may have caught a queued result before it was
                        // steered. Its timer also stays paused across restart.
                        let mut held = state.held;
                        if state.paused {
                            held.extend(line.inputs.iter().filter(|input| input.is_routine())
                                .map(|input| input.id.clone()));
                        }
                        (held, in_turn, state.order)
                    }
                    None => (line.held.clone(), line.in_turn, Vec::new()),
                };
                Ok::<_, io::Error>(edit(line, held, in_turn, &order))
            })();
            match result {
                Ok((value, changed)) => (Ok(value), changed),
                Err(error) => (Err(error), false),
            }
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
        self.read_line(id, |line| line.inputs).await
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

    /// A message leaves the line, its row in the conversation by now.
    pub(crate) async fn leave_line(&self, session: &str, id: &str, row: Value, how: Left) -> io::Result<()> {
        let reads = self.reads.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        if let Some(reads) = reads {
            return reads(session.to_owned(), id.to_owned(), row, how).await;
        }
        let id = id.to_owned();
        self.edit_line(session, move |line| ((), line.leave(&id, &how)))
            .await
            .map(drop)
    }

    /// The message `turn` starts with goes to its agent now, as `prompt`: a restart after this
    /// can't tell without asking the agent.
    pub(crate) async fn start_handing(&self, session: &str, turn: &str, prompt: &str) -> io::Result<()> {
        let (turn, prompt) = (turn.to_owned(), prompt.to_owned());
        self.edit_line(session, move |line| {
            let start = line.starting.as_mut().filter(|starting| starting.id == turn)
                .and_then(|starting| starting.starts.as_mut())
                .filter(|start| !start.handed.contains(&prompt));
            ((), start.map(|start| start.handed.push(prompt)).is_some())
        }).await.map(drop)
    }

    /// The agent has the message `turn` starts with, or that turn is over.
    pub(crate) async fn start_settled(&self, session: &str, turn: &str) -> io::Result<()> {
        let turn = turn.to_owned();
        self.edit_line(session, move |line| {
            ((), line.settle_start(&turn))
        }).await.map(drop)
    }

    /// Whether a message left the line to start a turn and its agent isn't known to have it.
    pub(crate) async fn start_left(&self, session: &str) -> bool {
        self.read_line(session, |line| line.starting.is_some()).await
            .is_ok_and(|left| left.unwrap_or_default())
    }

    /// The conversation's line as a resident starts, no turn of it taken up here: with a message
    /// whose start the one before left unfinished back at its front, to begin again where its
    /// agent never had it, else with its handoff to be settled.
    pub(crate) async fn line_after_restart(&self, session: &str) -> io::Result<Option<Vec<Input>>> {
        let Some((line, starting)) = self.read_line(session, |line| (line.inputs, line.starting)).await? else {
            return Ok(None);
        };
        let Some(starting) = starting else { return Ok(Some(line)) };
        // (A turn whose end is written is over: what became of its message is said there.)
        let open = self.open_turn_for(session, &starting.id).await?.is_some();
        self.edit_line(session, move |line| {
            if open {
                line.take_start_back();
            } else {
                line.settle_start(&starting.id);
            }
            (line.inputs.clone(), true)
        }).await
    }

    /// What the subagent's turns took and never read, but for what its turn `turn` was given
    /// again already.
    pub(crate) async fn unread_by_child(&self, child: &str, turn: &str) -> io::Result<Vec<Input>> {
        let turn = turn.to_owned();
        Ok(self.read_line(child, move |line| {
            let given = |input: &Input| input.steer_receipt.as_ref().is_some_and(|saved| saved.receipt.turn == turn);
            line.unread.into_iter().filter(|input| !given(input)).collect()
        }).await?.unwrap_or_default())
    }

    /// The subagent's turn `turn` was given `id` again. (Until it reads it, its next one is too.)
    pub(crate) async fn give_child_again(&self, child: &str, id: &str, turn: &str) -> io::Result<()> {
        let (id, turn) = (id.to_owned(), turn.to_owned());
        self.edit_line(child, move |line| {
            let receipt = line.unread.iter_mut().find(|input| input.id == id)
                .and_then(|input| input.steer_receipt.as_mut());
            let found = receipt.is_some();
            if let Some(saved) = receipt {
                saved.receipt.turn = turn;
            }
            ((), found)
        }).await.map(drop)
    }

    /// The subagent read `ids`, now if not in the turn it was sent them in.
    pub(crate) async fn child_read(&self, child: &str, ids: &[String]) -> io::Result<()> {
        let ids = ids.to_vec();
        self.edit_line(child, move |line| {
            let before = line.unread.len();
            line.unread.retain(|input| !ids.contains(&input.id));
            line.sent.extend(ids);
            ((), line.unread.len() != before)
        }).await.map(drop)
    }

    /// Each saved change to a conversation's line, as it's on disk.
    pub fn line_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.lines.subscribe()
    }

    /// Admit a provider completion before acknowledging its holder. This deliberately
    /// writes through the same conversation lock as the line actor, without waiting on
    /// that actor (it may itself be waiting for the native thread to start a user turn).
    pub(crate) async fn admit_completion(&self, session: &str, mut input: Input) -> io::Result<()> {
        kuvo_store::message_origin::mark_unsaid(&mut input.metadata);
        let saved = input.clone();
        let waiting = self
            .edit_line_knowing(session, Some(input.id), move |line, known| {
                if known {
                    let waiting = line.inputs.iter().find(|item| item.acknowledges(&saved.id));
                    return (waiting.cloned(), false);
                }
                let at = crate::inbox::place_in_line(&line.inputs, &saved);
                line.inputs.insert(at, saved.clone());
                line.completions.push(saved.id.clone());
                (Some(saved), true)
            })
            .await?
            .ok_or(ErrorKind::NotFound)?;
        if let Some(waiting) = waiting {
            self.own_turns.routine_admitted(session, waiting);
        }
        Ok(())
    }

    /// A holder may reconnect without having recorded the admission response.
    pub(crate) async fn confirm_completion(&self, session: &str, id: &str) -> io::Result<bool> {
        let wanted = id.to_owned();
        let (admitted, waiting) = self
            .edit_line_knowing(session, Some(id.to_owned()), move |line, admitted| {
                let waiting = line.inputs.iter().find(|item| item.acknowledges(&wanted)).cloned();
                ((admitted, waiting), false)
            })
            .await?
            .ok_or(ErrorKind::NotFound)?;
        if admitted && let Some(waiting) = waiting {
            self.own_turns.routine_admitted(session, waiting);
        }
        Ok(admitted)
    }

    /// Native delivery can overtake the fallback while it is gathering. Only retract
    /// a still separate, unselected message; a selected aggregate belongs to its turn.
    pub(crate) async fn retract_completion(&self, session: &str, id: &str) -> io::Result<bool> {
        let wanted = id.to_owned();
        let removed = self
            .edit_line(session, move |line| {
                let id = wanted;
                let removable = line.find(&id).is_some_and(|input| {
                    input.is_routine()
                        && input.start_state.is_none()
                        && !input.send_now
                        && input.routine_aliases().next().is_none()
                });
                if removable {
                    line.take(&id);
                }
                (removable, removable)
            })
            .await?
            .unwrap_or(false);
        if removed {
            self.own_turns.routine_retracted(session, id);
        }
        Ok(removed)
    }

    /// Change the saved line of a conversation that still exists: it's on disk before this
    /// returns, when `change` says it changed.
    pub async fn edit_line<T: Send + 'static>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Line) -> (T, bool) + Send + 'static,
    ) -> io::Result<Option<T>> {
        self.edit_line_knowing(id, None, |line, _| change(line)).await
    }

    /// `change` is also told whether this line has or ever had the message `about`.
    async fn edit_line_knowing<T: Send + 'static>(
        &self,
        id: &str,
        about: Option<String>,
        change: impl FnOnce(&mut Line, bool) -> (T, bool) + Send + 'static,
    ) -> io::Result<Option<T>> {
        let (session, lines) = (id.to_owned(), self.kept_lines.clone());
        let edited = self.mutate_existing_with_access(id, false, move |folder, header| {
            lines.edit(&session, folder, header, about, change)
        }).await?;
        Ok(edited.map(|(value, changed)| {
            if changed {
                self.lines.send_modify(|count| *count = count.wrapping_add(1));
            }
            value
        }))
    }

    /// What the conversation's line has now. None when it isn't here.
    async fn read_line<T: Send + 'static>(&self, id: &str, read: impl FnOnce(Line) -> T + Send + 'static) -> io::Result<Option<T>> {
        let Some(folder) = self.folder(id) else { return Ok(None) };
        let (session, lines) = (id.to_owned(), self.kept_lines.clone());
        let kept = tokio::task::spawn_blocking(move || {
            io::Result::Ok(match read_header(&folder, &session)? {
                Some(_) => Some(lines.read(&session)?),
                None => None,
            })
        }).await??;
        match kept {
            Some(Some(line)) => Ok(Some(read(line))),
            // (Its file couldn't be read as it was taken in: it may be by now.)
            Some(None) => self.edit_line(id, |line| (line.clone(), true)).await.map(|line| line.map(read)),
            None => Ok(None),
        }
    }

    /// Once no update is on trial, no file keeps a line any more.
    pub fn take_lines_out_of_files(&self) -> tokio::task::JoinHandle<()> {
        let store = self.clone();
        tokio::spawn(async move {
            while kuvo_store::kuvo_updates::on_trial(store.kept_lines.home()) {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            }
            if let Err(error) = store.unfile_lines().await {
                eprintln!("Taking what waits out of the conversations' files: {error}");
            }
        })
    }

    pub(crate) async fn unfile_lines(&self) -> io::Result<()> {
        let lines = self.kept_lines.clone();
        for id in tokio::task::spawn_blocking(move || lines.filed()).await?? {
            let (session, lines) = (id.clone(), self.kept_lines.clone());
            let done = self.mutate_existing_with_access(&id, false, move |folder, _| lines.unfile(&session, folder)).await;
            if let Err(error) = done {
                eprintln!("Taking what waits out of the file of {id}: {error}");
            }
        }
        Ok(())
    }
}
