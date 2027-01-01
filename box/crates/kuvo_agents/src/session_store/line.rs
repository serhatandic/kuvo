//! The conversation's line of waiting messages, and what goes with it.

pub(super) mod kept;

use super::{SessionStore, handover::receipts::{Proof, Resolution}, read_header};
use crate::inbox::{Delivery, IfAbsent, Input, Left, Start, StartState};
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
    /// What the box's queue says of it: the line only reads this.
    #[serde(skip)]
    queue: Admission,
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
    /// Changes to delivery facts written before this edit releases a message.
    #[serde(skip)]
    outcomes: Vec<(String, Resolution)>,
    #[serde(skip)]
    child: bool,
}

impl Line {
    /// Whether the box hands what's queued over itself.
    pub(crate) fn in_turn(&self) -> bool {
        self.queue.in_turn()
    }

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

    /// Stop may arrive on either side of staging the user row or
    /// leaving the line. Keep the outcome in the very same edit.
    pub(crate) fn stop_start(&mut self, turn: &str) -> bool {
        let left = self.starting.as_ref().is_some_and(|input| input.id == turn);
        let input = if left { self.starting.as_mut() } else { self.find_mut(turn) };
        let Some(input) = input else { return false };
        let Some(start) = input.starts.as_mut() else { return false };
        if !start.handed.is_empty() {
            let action = if left { IfAbsent::Carry } else { IfAbsent::Wait };
            return std::mem::replace(&mut start.if_absent, action) != action;
        }
        input.starts = None;
        input.held = false;
        self.outcomes.push((turn.to_owned(), Resolution::NotSent(Proof::BeforeWrite)));
        self.settle_start(turn);
        true
    }

    /// A write the native agent has ruled out. Do not take a
    /// replacement start if the person already chose to send it again.
    pub(crate) fn declined_start(&mut self, id: &str, start: &Start) -> bool {
        if self.find(id).is_some_and(|input| input.begins_unanswered() && input.starts.as_ref() == Some(start)) {
            // One native answer covers the whole write. Don't ask again for
            // each request it carried, as the agent may no longer be there.
            self.inputs.retain(|input| {
                if input.id == id || (start.carrier.is_some() && input.begins_unanswered() && input.starts.as_ref() == Some(start)) {
                    self.sent.push(input.id.clone());
                    return false;
                }
                true
            });
            let turn = start.carrier.as_deref().unwrap_or(id);
            self.outcomes.push((turn.to_owned(), Resolution::NotSent(Proof::Refused)));
            return true;
        }
        false
    }

    /// The message `turn` starts with, where it waits in the line for its agent to take it.
    fn begins(&mut self, turn: &str) -> Option<&mut Input> {
        self.find_mut(turn).filter(|input| input.begins_unanswered())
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
        let mut changed = turn.is_some_and(|turn| self.stop_start(&turn));
        for input in &mut self.inputs {
            if let Some(start) = input.starts.as_mut().filter(|start| !start.handed.is_empty()) {
                changed |= std::mem::replace(&mut start.if_absent, IfAbsent::Wait) != IfAbsent::Wait;
            } else if input.starts.take().is_some() {
                self.outcomes.push((input.id.clone(), Resolution::NotSent(Proof::BeforeWrite)));
                changed = true;
            }
        }
        changed
    }

    /// The agent took this one partway through its turn (`seenSteers`), so
    /// a handover later doesn't give it the message again.
    pub(crate) fn note_seen_steer(&mut self, provider: &str, id: &str) {
        let provider = crate::accounts::Provider::slot(provider);
        self.outcomes.push((id.to_owned(), Resolution::Received { provider, partial: false }));
    }

    /// `id` leaves the line, noted as it left. Whether it was still in it.
    pub(crate) fn leave(&mut self, id: &str, how: &Left) -> bool {
        let Some(input) = self.take(id) else { return false };
        match how {
            Left::Accepted(agent) => {
                self.note_seen_steer(agent, id);
                self.sent.push(id.to_owned());
            }
            // (Any other conversation's agent is told what came after its last reply.)
            Left::Refused if self.child => self.unread.push(input),
            // (Unless its turn was stopped meanwhile.)
            Left::Starts(agent) if input.starts.is_some() => {
                let starts = Some(Start { agent: agent.clone(), ..Start::default() });
                self.starting = Some(Input { starts, ..input });
            }
            Left::Starts(_) | Left::Refused => {
                // A stopped preparation or an explicitly unread steer
                // cannot be dropped while waiting for the end-of-turn save.
                let proof = if matches!(how, Left::Refused) { Proof::Refused } else { Proof::BeforeWrite };
                self.outcomes.push((id.to_owned(), Resolution::NotSent(proof)));
                self.sent.push(id.to_owned());
            }
            Left::Began => self.sent.push(id.to_owned()),
        }
        true
    }
}

/// The box's queue, as far as it decides which of the line's messages may start.
#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Admission {
    paused: bool,
    held: Vec<String>,
    order: Vec<String>,
    /// It keeps messages of its own.
    #[serde(skip)]
    keeps: bool,
}

impl Admission {
    /// The box hands what's queued over in its own order: after a turn only what's steered starts
    /// by itself. (A paused queue can consist entirely of ordinary inbox messages.)
    fn in_turn(&self) -> bool {
        self.paused || self.keeps || !self.held.is_empty() || !self.order.is_empty()
    }

    /// What the box holds of `line` (a Stop held it): it stays there until it's steered or let go.
    /// (Stop may have caught a queued result before it was steered. Its timer also stays paused
    /// across a restart.)
    fn held(&self, line: &[Input]) -> Vec<String> {
        let paused = line.iter().filter(|input| self.paused && input.is_routine());
        self.held.iter().chain(paused.map(|input| &input.id)).cloned().collect()
    }
}

impl SessionStore {
    /// When a message that waits came.
    pub async fn waiting_since(&self, session: &str, id: &str) -> io::Result<Option<u64>> {
        self.kept_lines.waiting_since(session, id).await
    }

    pub(crate) async fn waiting_sessions(&self) -> io::Result<std::collections::HashSet<String>> {
        let lines = self.kept_lines.clone();
        tokio::task::spawn_blocking(move || lines.waiting_sessions()).await?
    }

    /// Also used on handover, before an old resident can convert queued
    /// messages to steers for the next resident.
    pub(crate) async fn move_holds_line(&self, session: &str) -> io::Result<bool> {
        let Some(home) = self.home() else { return Ok(false) };
        let id = session.to_owned();
        tokio::task::spawn_blocking(move || {
            use kuvo_store::move_fence::{self, Admission};
            move_fence::held(&home.join("run"), &id, Admission::AgentLine)
        }).await?
    }

    /// What waits in the conversation's line, which of it the box holds, and whether the box hands
    /// what's queued over itself.
    pub(crate) async fn admitted_line(&self, session: &str) -> io::Result<Option<(Vec<Input>, Vec<String>, bool)>> {
        let Some((inputs, mut held, in_turn)) = self.read_line(session, |line| {
            let held = line.queue.held(&line.inputs);
            (line.inputs, held, line.queue.in_turn())
        }).await? else { return Ok(None) };
        let moving = !inputs.is_empty() && self.move_holds_line(session).await?;
        if moving {
            // A provider can deliver a completion as a steer even after
            // the last turn ended. It must not start the next turn here.
            held.extend(inputs.iter().map(|i| i.id.clone()));
        }
        Ok(Some((inputs, held, in_turn || moving)))
    }

    /// Earlier residents promoted the whole line to steers on handover. Only undo
    /// that for messages with a saved queue position and no start or handoff.
    pub(crate) async fn restore_admission(&self, session: &str) -> io::Result<Option<(Vec<Input>, Vec<String>, bool)>> {
        self.edit_line(session, |line| {
            let mut changed = false;
            for input in &mut line.inputs {
                if input.held && input.delivery == Delivery::Steer
                    && !input.send_now && input.start_state.is_none() && input.starts.is_none()
                    && input.steer_receipt.is_none() && line.queue.order.contains(&input.id)
                {
                    input.delivery = Delivery::Queue;
                    input.held = false;
                    changed = true;
                }
            }
            ((line.inputs.clone(), line.queue.held(&line.inputs), line.in_turn()), changed)
        }).await
    }

    /// Only the identities and revisions are needed to confirm deletion.
    /// A stranded edit must not prevent reading these or deleting the session.
    pub async fn menu_work(&self, id: &str, turn: Option<String>) -> io::Result<kuvo_protocol::session_menu::Work> {
        let user = if turn.is_some() { self.latest_input(id).await? } else { None };
        let line = self.read_line(id, |line| {
            line.inputs.into_iter().map(|item| kuvo_protocol::session_menu::Pending {
                compaction: item.is_compaction(),
                id: item.id,
                revision: item.revision,
            }).collect()
        }).await?.unwrap_or_default();
        Ok(kuvo_protocol::session_menu::Work { turn, user, line })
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

    pub(crate) async fn native_thread(&self, session: &str, provider: &str) -> io::Result<Option<String>> {
        let Some(provider) = crate::accounts::Provider::of_model(provider) else { return Ok(None) };
        let Some(state) = self.saved_state(session, &provider.to_string()).await? else { return Ok(None) };
        Ok(super::native_delete::identity(provider.kind, &state).map(str::to_owned))
    }

    /// Each retry can go to a different agent under a different native ID.
    /// Replace the previous attempt only once its outcome was settled.
    pub(crate) async fn start_handing(
        &self, session: &str, turn: &str, attempt: Start, carries: bool,
    ) -> io::Result<()> {
        let continuation = attempt.handed.first().is_some_and(|id| id != turn);
        let id = turn.to_owned();
        let allowed = self.edit_line(session, move |line| {
            let turn = id;
            let starting = if line.starting.as_ref().is_some_and(|starting| starting.id == turn) {
                line.starting.as_mut()
            } else {
                line.begins(&turn)
            };
            let mut attempt = attempt;
            if let Some(start) = starting.and_then(|input| input.starts.as_mut()) {
                if start.if_absent != IfAbsent::Retry {
                    return (false, false);
                }
                *start = attempt.clone();
            } else if continuation {
                // A continuation can carry new requests even though the
                // original start has been answered and left the line.
                attempt.carrier = Some(turn.clone());
                attempt.if_absent = IfAbsent::Wait;
            } else {
                return (false, false);
            }
            if carries || attempt.carrier.is_some() {
                line.outcomes.push((turn, Resolution::Unknown(attempt)));
            }
            (true, true)
        }).await?.ok_or(ErrorKind::NotFound)?;
        if !allowed {
            return Err(ErrorKind::Interrupted.into());
        }
        Ok(())
    }

    /// The adapter ended without a receipt. Keep a visible Send Again
    /// in the same line a restart would restore, before writing the idle row.
    pub(crate) async fn unconfirmed_start(&self, session: &str, turn: &str) -> io::Result<()> {
        let turn = turn.to_owned();
        self.edit_line(session, move |line| {
            if line.starting.as_ref().is_some_and(|input| input.id == turn) {
                line.take_start_back();
            }
            let Some(start) = line.begins(&turn).and_then(|input| input.starts.as_mut()) else {
                return ((), false);
            };
            start.if_absent = IfAbsent::Wait;
            ((), true)
        }).await.map(drop)
    }

    /// The agent has the message `turn` starts with, or that turn is over (`over`).
    pub(crate) async fn start_settled(&self, session: &str, turn: &str, over: bool) -> io::Result<()> {
        let turn = turn.to_owned();
        self.edit_line(session, move |line| {
            let settled = line.settle_start(&turn);
            let before = line.inputs.len();
            line.inputs.retain(|input| {
                if input.starts.as_ref().and_then(|start| start.carrier.as_ref()) == Some(&turn) {
                    line.sent.push(input.id.clone());
                    return false;
                }
                true
            });
            let settled = settled || line.inputs.len() != before;
            // (In the line still, it leaves once what its agent said is saved. Where its turn ended
            // without its agent having it, nothing was cut off: it's the person's to send again.)
            let waiting = line.begins(&turn).filter(|input| input.starts.as_ref().is_some_and(|start| !start.heard));
            let noted = waiting.is_some();
            if let Some(input) = waiting {
                input.starts = input.starts.take().filter(|_| !over).map(|start| Start { heard: true, ..start });
            }
            ((), settled || noted)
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

    /// A turn ended with these still in its agent's hands: `missed` it never read, and it's `asked`
    /// about the others.
    pub(crate) async fn steers_ended(&self, session: &str, missed: Vec<String>, asked: Vec<String>) -> io::Result<()> {
        self.edit_line(session, move |line| {
            for input in &mut line.inputs {
                let Some(receipt) = &mut input.steer_receipt else { continue };
                if missed.contains(&input.id) {
                    (receipt.taken, receipt.missed) = (true, true);
                } else if asked.contains(&input.id) {
                    (receipt.taken, receipt.under_way) = (true, false);
                }
            }
            ((), true)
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

    pub(crate) fn line_changed(&self) {
        self.lines.send_modify(|count| *count = count.wrapping_add(1));
    }

    /// Each saved change to a conversation's line or change to what it waits on.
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
        let background = self.background().clone();
        let edited = self.mutate_existing_with_access(id, false, move |folder, header| {
            let ((value, waiting), changed) = lines.edit(&session, folder, header, about, move |line, known| {
                let (value, changed) = change(line, known);
                // Input::held selects a message across a restart. Only the
                // queue and an open edit can pause an automatic result.
                let waiting = !line.queue.paused && line.inputs.iter().chain(&line.starting).any(|input| {
                    !input.edit_hold && !input.service_result() && !line.queue.held.contains(&input.id)
                        && (input.is_command_result() || input.background_command())
                });
                ((value, waiting), changed)
            })?;
            background.command_queued(&session, waiting);
            Ok((value, changed))
        }).await?;
        Ok(edited.map(|(value, changed)| {
            if changed {
                self.line_changed();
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
            while store.kept_lines.on_trial().unwrap_or(true) {
                if let Err(error) = store.catch_files_up().await {
                    eprintln!("Writing what waits to the conversations' files: {error}");
                }
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            }
            if let Err(error) = store.unfile_lines().await {
                eprintln!("Taking what waits out of the conversations' files: {error}");
            }
        })
    }

    pub(super) async fn catch_files_up(&self) -> io::Result<()> {
        let lines = self.kept_lines.clone();
        for id in tokio::task::spawn_blocking(move || lines.filed(true)).await?? {
            let (session, lines) = (id.clone(), self.kept_lines.clone());
            let done = self.mutate_existing_with_access(&id, false, move |folder, _| lines.catch_up(&session, folder)).await;
            if let Err(error) = done {
                eprintln!("Writing what waits to the file of {id}: {error}");
            }
        }
        Ok(())
    }

    pub(crate) async fn unfile_lines(&self) -> io::Result<()> {
        let lines = self.kept_lines.clone();
        let filed = tokio::task::spawn_blocking(move || {
            lines.stays()?;
            lines.filed(false)
        });
        for id in filed.await?? {
            let (session, lines) = (id.clone(), self.kept_lines.clone());
            let done = self.mutate_existing_with_access(&id, false, move |folder, _| lines.unfile(&session, folder)).await;
            if let Err(error) = done {
                eprintln!("Taking what waits out of the file of {id}: {error}");
            }
        }
        Ok(())
    }
}
