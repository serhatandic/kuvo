//! The line of messages waiting for a conversation's agent: when each goes,
//! into the turn under way or as a turn of its own.

use super::{Cancelled, Command, Compacting, Doing, Edited, LineEdit, Live, Reply, Service, State};
use crate::{
    inbox::{Delivery, IfAbsent, InboxEvent, Input, Left, SavedReceipt, Start, StartState, next_in_line},
    session::{Steer, TurnKind},
    session_view,
    turn_runtime::{RunningTurn, SwitchWaits},
    turn_setup::turn_setup,
};
use kuvo_store::message_origin;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, ErrorKind},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Watch just this thread. A relist, exit or Stop can all change what
/// blocks the line. No turn, transcript row or handoff exists while it waits.
pub(super) struct Waiting {
    id: String,
    ended: Option<bool>,
    _cancel: tokio_util::sync::DropGuard,
}

pub(super) async fn before_turn(
    agents: &crate::resident::ResidentAgents,
    store: &crate::session_store::SessionStore,
    session: &str,
) -> Option<(crate::roster::TurnWait, crate::roster::TurnReadiness)> {
    for entry in agents.roster().all() {
        let Some(changes) = entry.agent.waiting_before_turn(session).await else { continue };
        // Work on an old provider doesn't block a different one.
        let header = store.read(session).await.ok()??;
        let provider = header.shared_fields().get("model")?["providerID"].as_str()
            .and_then(crate::accounts::Provider::of_model)?;
        if entry.account.provider() == provider {
            // A replacement during the header read still needs a recheck,
            // even when the new list of commands happens to be identical.
            let wait = changes.borrow().clone()?;
            return Some((wait, changes));
        }
    }
    None
}

#[derive(Default, PartialEq)]
pub(super) enum Recovery {
    #[default]
    None,
    Checking,
    Question,
}

/// How often uncertain handoffs are looked at again.
const CHECK_STEERS: Duration = Duration::from_secs(1);
/// How often an agent that has no sign of a message is asked again: a write can still arrive after it.
const LATE_CHECKS: u8 = 10;
/// How often one that can't be asked (it doesn't start, it was signed out of) is tried.
const UNASKED_CHECKS: u8 = 60;
/// How long a wake-up that's due waits to look again at a queue that couldn't be read.
const UNREAD_QUEUE: Duration = Duration::from_secs(3);
/// The next lease deadline, always later than the one it replaces so an old timer never ends
/// a renewed edit.
fn next_edit_lease(previous: u64) -> u64 {
    let wanted = kuvo_store::now_ms_u64().saturating_add(kuvo_store::EDIT_HOLD_LEASE_MS);
    if wanted <= previous {
        previous.saturating_add(1)
    } else {
        wanted
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SteerMode {
    CurrentTurn,
    ResumeRoutine,
}

/// An answer whose handoff was in flight at Stop. Keep its receipt until the
/// native agent proves acceptance or refusal; only the latter may discard it.
const STOPPED_ANSWER: &str = "askAnswerStopped";

/// A person's Work Queue choice is read only from their own message, never from
/// the routine news that accompanied it.
const ROUTINE_NEWS: &str = "\n\n[Routine news from Kuvo]";

fn before_routine_news(text: &str, original: Option<u64>) -> &str {
    original.and_then(|len| usize::try_from(len).ok())
        .filter(|&len| text.get(len..).is_some_and(|rest| rest.starts_with(ROUTINE_NEWS)))
        .and_then(|len| text.get(..len)).unwrap_or(text)
}

fn agent_letter(input: &Input) -> bool {
    input.metadata.as_ref().and_then(|metadata| metadata.get("kuvo"))
        .and_then(|kuvo| kuvo.pointer("/parts/mail")).is_some_and(Value::is_object)
        || input.text.starts_with("[Message from ")
}

fn persons(input: &Input) -> bool {
    let metadata = input.metadata.clone().map(Value::Object);
    kuvo_store::message_origin::from_person(&input.text, metadata.as_ref())
}

/// What the person wrote, which ends a call of Kuvo's own that waits for them. Their answer to a
/// card is that card's alone: another one that's open stays.
fn wrote(input: &Input) -> bool {
    let kuvo = input.metadata.as_ref().and_then(|metadata| metadata.get("kuvo"));
    persons(input) && input.card_answer.is_none()
        && !kuvo.is_some_and(|kuvo| kuvo.get("answer").is_some() || kuvo.get("questionAnswer").is_some())
}

fn stopped_answer(input: &Input) -> bool {
    input.card_answer.is_some() && input.other.get(STOPPED_ANSWER) == Some(&Value::Bool(true))
}

/// Chosen to start before Kuvo stopped. A handoff still has to be
/// settled before this intent can be acted on.
fn selected_to_start(input: &Input) -> bool {
    input.send_now || input.start_state == Some(StartState::Preparing)
}

pub(super) enum Request {
    ArchiveIdle {
        session: String,
        activity: u64,
        descendants: BTreeSet<String>,
        held: BTreeSet<String>,
        patch: crate::session_store::SessionPatch,
        external_waiting: Arc<dyn Fn() -> bool + Send + Sync>,
        reply: Reply<Option<serde_json::Map<String, Value>>>,
    },
    Prompt {
        session: String,
        input: Box<Input>,
        handoff: Option<String>,
        reply: Reply<()>,
    },
    StopAndSend {
        session: String,
        id: String,
        offer: String,
        reply: Reply<Vec<String>>,
    },
    SetDelivery {
        session: String,
        id: String,
        delivery: Delivery,
        into: bool,
        now: bool,
        retry: bool,
        /// Whether it begins a turn, rather than going into or after one that goes on.
        reply: Reply<bool>,
    },
    Cancel {
        session: String,
        id: String,
        defer: bool,
        reply: Reply<Cancelled>,
    },
    Edit {
        session: String,
        id: String,
        edit: LineEdit,
        reply: Reply<Edited>,
    },
    /// Open for editing (`queue.edit`) is held: not delivered until saved or let go.
    EditHold {
        session: String,
        id: String,
        hold: bool,
        reply: Reply<bool>,
    },
    /// The open editor is still there: renew its lease on the held message.
    EditRenew {
        session: String,
        id: String,
        reply: Reply<bool>,
    },
    Confirm {
        session: String,
        id: String,
        reply: Reply<bool>,
    },
    CancelHandoff {
        session: String,
        id: String,
        token: String,
        reply: Reply<bool>,
    },
    Interrupt {
        session: String,
        resume: bool,
        /// The turns it's for, where it names them: another one goes on (`Doing::is_past`).
        only: Option<Vec<String>>,
        reply: Reply<Stopping>,
    },
    Compact {
        session: String,
        reply: Reply<Compacting>,
    },
    StopBackground {
        session: String,
        commands: bool,
        reply: Reply<bool>,
    },
    /// The box's answer to a line that asked before it went on: whether it still waited for it.
    GoOn {
        session: String,
        goes: bool,
        reply: Reply<bool>,
    },
    /// The turn under way goes on on the conversation's model once the step it's at is done.
    /// Answered with that turn.
    Switch {
        session: String,
        reply: Reply<Option<Switched>>,
    },
    /// A turn the agent on `provider` began on its own: whether one here takes it.
    OwnTurn {
        service_result: bool,
        session: String,
        provider: String,
        reply: Reply<bool>,
    },
}

impl Steered {
    pub(super) fn session(&self) -> &str {
        &self.session
    }
}

impl Request {
    pub(super) fn session(&self) -> &str {
        match self {
            Self::ArchiveIdle { session, .. }
            | Self::Prompt { session, .. }
            | Self::StopAndSend { session, .. }
            | Self::SetDelivery { session, .. }
            | Self::Cancel { session, .. }
            | Self::Edit { session, .. }
            | Self::EditHold { session, .. }
            | Self::EditRenew { session, .. }
            | Self::Confirm { session, .. }
            | Self::CancelHandoff { session, .. }
            | Self::Interrupt { session, .. }
            | Self::Compact { session, .. }
            | Self::StopBackground { session, .. }
            | Self::GoOn { session, .. }
            | Self::Switch { session, .. }
            | Self::OwnTurn { session, .. } => session,
        }
    }

    fn while_editing(self) {
        // (No turn is under way: the one its edit starts is on the new model.)
        if let Self::Switch { reply, .. } = self {
            let _ = reply.send(Ok(None));
            return;
        }
        self.while_unavailable(|| refused("A message edit is under way."));
    }

    pub(super) fn while_unavailable(self, busy: impl Fn() -> io::Error) {
        match self {
            Self::ArchiveIdle { reply, .. } => { let _ = reply.send(Ok(None)); }
            Self::Prompt { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::StopAndSend { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::SetDelivery { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Cancel { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Edit { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::EditHold { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::EditRenew { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Confirm { reply, .. }
            | Self::CancelHandoff { reply, .. }
            | Self::StopBackground { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Interrupt { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Compact { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::Switch { reply, .. } => {
                let _ = reply.send(Err(busy()));
            }
            Self::GoOn { reply, .. } | Self::OwnTurn { reply, .. } => {
                let _ = reply.send(Ok(false));
            }
        }
    }
}

/// Notices for subagents' conversations (the child, the words), written in the order they're
/// sent, one after another, off the actor.
pub(super) fn notices(store: crate::session_store::SessionStore, feed: crate::feed::Feed)
    -> tokio::sync::mpsc::UnboundedSender<(String, String)>
{
    let (notices, mut sent) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();
    tokio::spawn(async move {
        while let Some((child, text)) = sent.recv().await {
            let _ = crate::subagent::ResumeChild::notice_for(&store, &feed, &child, text).await;
        }
    });
    notices
}

/// A child message whose caller still needs a reply.
enum PassOn {
    Parent { parent: String, input: Input },
    ChildAnswer {
        parent: String,
        input: Input,
        accepted: tokio::sync::oneshot::Receiver<io::Result<crate::subagent::ChildTook>>,
    },
}

/// A turn an agent began on its own, taken: it starts once nothing runs.
pub(super) struct OwnStart {
    service_result: bool,
    model: crate::session::ModelRef,
}

/// A turn put on another model, and how many subagents work for it.
pub struct Switched {
    turn: Switching,
    subagents: usize,
}

enum Switching {
    Turn(RunningTurn),
    /// Its agent gets ready.
    Starts,
    /// The turn is a summary: the next one is on the new model.
    Summary,
    /// It couldn't be told: the next one is on the new model.
    NextTurn,
}

impl Switched {
    pub(super) fn next_turn() -> Self {
        Self { turn: Switching::NextTurn, subagents: 0 }
    }

    /// What it does first. (Its agent may be asked.)
    pub async fn waits(self) -> SwitchWaits {
        match self.turn {
            Switching::Turn(turn) => turn.switch_waits(self.subagents).await,
            Switching::Starts => SwitchWaits::Step,
            Switching::Summary => SwitchWaits::Summary,
            Switching::NextTurn => SwitchWaits::Turn,
        }
    }
}

pub(super) enum Stopping {
    Turn(RunningTurn),
    /// Its agent was getting ready: the turn stops as soon as it can.
    Starting,
    /// The child had work of its own; requested Stop on its native task if supported.
    Child,
    Nothing,
}

#[derive(Clone)]
pub(super) struct Relay {
    child: String,
    provider: String,
}
pub(super) struct Steered {
    session: String,
    turn: String,
    input: Input,
    provider: String,
    /// The receipt saved before the handoff, if the agent gave one.
    receipt: Option<SavedReceipt>,
    answer: Steer,
    handing: Arc<Handing>,
}

/// A message on its way into the turn under way.
#[derive(Default)]
pub(super) struct Handing {
    /// The person took it back meanwhile.
    cancelled: AtomicBool,
    /// Its agent was given it, and reads it once its step is over.
    given: AtomicBool,
}

/// Whether an agent has a message that was going to it.
#[derive(Clone, Copy, PartialEq)]
enum Has {
    Yes,
    No,
    /// Not known now: it couldn't be asked, or may still be at it.
    Unknown,
    /// This agent can't say, now or later, and no process of it is at it any more.
    NeverSays,
    /// It went to a conversation with the agent that another has replaced: nobody can say any more.
    Replaced,
}

/// What came of looking at a conversation's uncertain handoffs.
#[derive(Default)]
pub(super) struct Settled {
    /// One is to go again.
    retry: bool,
    /// Starts that were cut short and go again, unless one was begun again meanwhile.
    again: Vec<Again>,
    /// Any is still uncertain, and it can still be told: they're looked at again.
    remaining: bool,
    /// One its agent was asked about has no sign of it, or it couldn't be asked: that's done this
    /// often, then it's the person's.
    tries: Option<u8>,
    /// Those the agent was asked about and that wait for the person now. None where it wasn't asked.
    left: Option<BTreeSet<String>>,
}

/// A start whose agent didn't have the message.
pub(super) struct Again {
    id: String,
    /// As it was when its agent was asked.
    start: Start,
    /// Its agent can't say, so it's this once.
    once: bool,
}

/// The turn a conversation has, as its uncertain handoffs are looked at.
enum Under {
    None,
    /// Between two attempts at it: its agent's process went.
    Between,
    /// Getting ready: after a restart, to go on with what an earlier resident left under way.
    Starts,
    Way(Live),
}

/// A message passed on for a subagent, refused before it went in line: no longer one to settle.
pub(super) fn forget_relay(state: &mut State, request: &Request) {
    if let Request::Prompt { session, input, .. } = request
        && let Some(conversation) = state.conversations.get_mut(session)
    {
        conversation.relays.remove(&input.id);
    }
}

fn refused(why: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, why.to_owned())
}

fn missing(session: &str) -> io::Error {
    io::Error::new(ErrorKind::NotFound, format!("No session {session}."))
}

// Compare actual delays as well as saved times. After a clock rollback only
// a command can wait longer than the ordinary one-minute guard.
fn next_news<'a>(news: impl Iterator<Item = &'a Input>) -> Option<(u64, u64)> {
    let now = kuvo_store::now_ms_u64();
    news.filter_map(|input| {
        let at = input.routine_at()?;
        let cap = if input.is_background_result() { crate::background::COMMAND_WAIT_MS } else { 60_000 };
        Some((at.saturating_sub(now).min(cap), at))
    }).min()
}

impl Service {
    pub(super) async fn line_request(&self, state: &mut State, request: Request) {
        let _rental = if matches!(&request, Request::Prompt { .. } | Request::SetDelivery { .. } | Request::StopAndSend { .. } | Request::Compact { .. } | Request::OwnTurn { .. }) {
            match self.admit_turn() {
                Ok(permit) => permit,
                Err(_) => {
                    forget_relay(state, &request);
                    request.while_unavailable(|| io::Error::new(ErrorKind::WouldBlock, "The rented computer cannot take work right now."));
                    return;
                }
            }
        } else { None };
        let conversation = if matches!(&request, Request::ArchiveIdle { .. }) {
            state.conversations.get(request.session())
        } else {
            Some(&*state.conversation(request.session()))
        };
        if conversation.is_some_and(|conversation|
            conversation.editing || conversation.waiting_files.iter()
                .any(|command| matches!(command, Command::EditResend { .. })))
        {
            forget_relay(state, &request);
            request.while_editing();
            return;
        }
        match request {
            Request::ArchiveIdle { session, activity, descendants, mut held, patch, external_waiting, reply } => {
                let answer = async {
                    if state.closing || external_waiting() || state.conversations.get(&session).is_some_and(|c| c.retired) {
                        return Ok(None);
                    }
                    let recovering = state.conversations.get(&session).is_some_and(|c|
                        c.recovery_wait.is_some() || c.recovery_failed);
                    // This actor also admits native prompts. Check active identities only,
                    // walking their current stored ancestry rather than scanning every chat.
                    held.extend(state.conversations.iter().filter(|(_, c)|
                        !matches!(c.doing, Doing::Idle) || c.editing || c.recovered.is_some()
                        || c.own.is_some() || (c.checking && c.recovery_wait.is_none())
                        || !c.handing.is_empty() || !c.child_inputs.is_empty())
                        .map(|(id, _)| id.clone()));
                    held.extend(self.store.background().work(false).into_keys());
                    held.extend(self.asks.pending().borrow().keys().map(|key| key.session.clone()));
                    let mut seen = BTreeSet::new();
                    let mut pending: Vec<_> = held.into_iter().collect();
                    while let Some(id) = pending.pop() {
                        if descendants.contains(&id) {
                            return Ok(None);
                        }
                        if !seen.insert(id.clone()) {
                            continue;
                        }
                        let Some(header) = self.store.read(&id).await? else {
                            // A helper can have a parent on a different computer.
                            continue;
                        };
                        let fields = header.shared_fields();
                        let notes = fields.get("metadata").and_then(|m| m.get("kuvo")).unwrap_or(&Value::Null);
                        pending.extend(header.parent().into_iter().chain(notes["engineFor"].as_str())
                            .chain(notes["startedBy"].as_str()).chain(notes["line"].as_array().into_iter().flatten().filter_map(Value::as_str))
                            .map(str::to_owned));
                    }
                    let Some(header) = self.store.read(&session).await? else {
                        return Ok(None);
                    };
                    let header = header.shared_fields();
                    let time = header.get("time").unwrap_or(&Value::Null);
                    let last = time["activity"].as_u64().or_else(|| time["idle"].as_u64())
                        .or_else(|| time["created"].as_u64()).unwrap_or(0);
                    let metadata = header.get("metadata").unwrap_or(&Value::Null);
                    if last != activity || metadata["kuvo.pinned"] == true
                        || metadata["kuvo.archived"] == true
                        || metadata["kuvo"]["archived"] == true
                        || (!recovering && (self.store.open_turn(&session).await?.is_some()
                            || !self.store.line(&session).await?.is_some_and(|line| line.is_empty())))
                    {
                        return Ok(None);
                    }
                    for entry in self.agents.roster().all() {
                        if !recovering && entry.agent.keeps_working(&session).await? {
                            return Ok(None);
                        }
                    }
                    if external_waiting() || self.asks.pending().borrow().keys().any(|key| descendants.contains(&key.session))
                        || self.store.background().work(false).keys().any(|id| descendants.contains(id))
                    {
                        return Ok(None);
                    }
                    let saved = self.store.update(&session, patch).await?;
                    if recovering && saved.is_some() {
                        self.release_recovery(state, &session);
                        state.conversation(&session).recovery_failed = true;
                    }
                    Ok(saved)
                }.await;
                let _ = reply.send(answer);
            }
            Request::Prompt {
                session,
                input,
                handoff,
                reply,
            } => {
                let id = input.id.clone();
                match Box::pin(self.enqueue(state, &session, *input, handoff)).await {
                    // (For a subagent: in the line of the conversation that started it, in its
                    // place among that one's commands, now or once it's free. Handled as soon
                    // as this request is done, not from inside it: see `State::passed_on`.)
                    Ok(Some(PassOn::Parent { parent, input })) => {
                        let request = Request::Prompt { session: parent, input: Box::new(input), handoff: None, reply };
                        state.passed_on.push_back(Command::Line(request));
                    }
                    Ok(Some(PassOn::ChildAnswer { parent, mut input, accepted })) => {
                        // Wait off the session actor. Until native acceptance the original
                        // card is the durable retry, so write no transcript receipt yet.
                        let service = self.clone();
                        tokio::spawn(async move {
                            let result = async {
                                use crate::subagent::ChildTook;
                                // (Kept as it heard it: an answer sent before in other words
                                // isn't replaced by this one.)
                                let heard = match accepted.await.map_err(|_| ErrorKind::BrokenPipe)?? {
                                    ChildTook::No => return Err(io::Error::other("The subagent didn't take the answer. Try again.")),
                                    ChildTook::Later => {
                                        crate::subagent::forget_sent_answer(&service.store, &session, &id).await;
                                        let (service, session, id) = (service.clone(), session.clone(), id.clone());
                                        tokio::spawn(async move { service.with_child(&session, &id).await });
                                        return Ok(());
                                    }
                                    ChildTook::Now => None,
                                    ChildTook::Before(words) => {
                                        // The receipt proves the old words, not the sender of
                                        // this retry. Never attribute it to whoever retried.
                                        if let Some(details) = input.metadata.as_mut()
                                            .and_then(|m| m.get_mut("kuvo"))
                                            .and_then(|m| m.get_mut("questionAnswer"))
                                            .and_then(Value::as_object_mut)
                                        {
                                            details.remove("by");
                                            for field in details.get_mut("fields").and_then(Value::as_array_mut)
                                                .into_iter().flatten().filter_map(Value::as_object_mut)
                                            {
                                                field.remove("answer");
                                            }
                                        }
                                        (words != input.text).then(|| Input { text: words, ..input.clone() })
                                    }
                                };
                                let row = service.record(&session, heard.as_ref().unwrap_or(&input)).await?;
                                crate::subagent::forget_sent_answer(&service.store, &session, &id).await;
                                if !service.leave_line(&session, &id, row.clone(), Left::Began).await? {
                                    service.delivered(&session, &id, row).await;
                                }
                                match heard {
                                    Some(_) => Err(io::Error::new(ErrorKind::AlreadyExists, "The subagent already had your earlier answer, so this one wasn't sent.")),
                                    None => Ok(()),
                                }
                            }.await;
                            if result.is_err() {
                                service.not_with_child(&session, &id).await;
                            }
                            if let Some(commands) = service.commands.upgrade() {
                                let _ = commands.send(Command::ChildInputFinished { parent, id }).await;
                            }
                            let _ = reply.send(result);
                        });
                    }
                    answer => {
                        if answer.is_err() {
                            // (A message passed on for a subagent that didn't go in line isn't one.)
                            state.conversation(&session).relays.remove(&id);
                        }
                        let _ = reply.send(answer.map(drop));
                    }
                }
            }
            Request::StopAndSend { session, id, offer, reply } => {
                let _ = reply.send(self.stop_and_send(state, &session, &id, &offer).await);
            }
            Request::SetDelivery {
                session,
                id,
                delivery,
                into,
                now,
                retry,
                reply,
            } => {
                // (A turn being stopped, or that has ended and isn't settled yet, doesn't go on.)
                let goes_on = match &state.conversation(&session).doing {
                    Doing::Running(live) => !live.turn.is_finishing(),
                    Doing::Starting { stop, .. } => !stop.is_cancelled(),
                    _ => false,
                };
                let answer = self
                    .set_delivery(state, &session, &id, delivery, into, now, retry)
                    .await;
                let _ = reply.send(answer.map(|()| !goes_on));
            }
            Request::Cancel {
                session,
                id,
                defer,
                reply,
            } => {
                let answer = self.cancel(state, &session, &id, defer).await;
                let _ = reply.send(answer);
            }
            Request::Edit {
                session,
                id,
                edit,
                reply,
            } => {
                let _ = reply.send(self.edit(state, &session, &id, edit).await);
            }
            Request::EditHold {
                session,
                id,
                hold,
                reply,
            } => {
                let _ = reply.send(self.edit_hold(state, &session, &id, hold).await);
            }
            Request::EditRenew { session, id, reply } => {
                let _ = reply.send(self.renew_edit(&session, &id).await);
            }
            Request::Confirm { session, id, reply } => {
                let _ = reply.send(self.confirm(&session, &id).await);
            }
            Request::CancelHandoff {
                session,
                id,
                token,
                reply,
            } => {
                let _ = reply.send(self.cancel_handoff(&session, id, token).await);
            }
            Request::Interrupt {
                session,
                resume,
                only,
                reply,
            } => {
                let answer = async {
                    if state.conversation(&session).doing.is_past(only.as_deref()) {
                        return Ok(Stopping::Nothing);
                    }
                    if !resume {
                        self.stop_line(state, &session).await?;
                    }
                    Ok(self.interrupt(state, &session, resume).await)
                }.await;
                let _ = reply.send(answer);
            }
            Request::StopBackground { session, commands, reply } => {
                if self.store.background().has_helpers(&session) {
                    state.conversation(&session).decline_own = true;
                    if let Some(own) = state.conversation(&session).own.take() {
                        self.discard_own(&session, &own.model.provider).await;
                    }
                    if matches!(state.conversation(&session).doing, Doing::Idle) {
                        self.discard_pending_own(&session).await;
                    }
                }
                let _ = reply.send(self.stop_background(&session, commands).await);
            }
            Request::Compact { session, reply } => {
                let _ = reply.send(self.compact(state, &session, false).await);
            }
            Request::Switch { session, reply } => {
                let _ = reply.send(self.switch_turn(state, &session).await);
            }
            Request::GoOn { session, goes, reply } => {
                let _ = reply.send(Ok(self.answered(state, &session, goes).await));
            }
            Request::OwnTurn {
                service_result,
                session,
                provider,
                reply,
            } => {
                let taken = self.own_turn(state, &session, provider, service_result).await;
                let _ = reply.send(Ok(taken));
            }
        }
    }

    async fn switch_turn(
        &self,
        state: &mut State,
        session: &str,
    ) -> io::Result<Option<Switched>> {
        let doing = &state.conversation(session).doing;
        let turn = match doing {
            Doing::Running(live) if live.compacting => return Ok(Some(Switched { turn: Switching::Summary, subagents: 0 })),
            Doing::Running(live) if !live.turn.is_finishing() => Switching::Turn(live.turn.clone()),
            Doing::Starting { stop, .. } if !stop.is_cancelled() => Switching::Starts,
            // (One being stopped goes on nowhere.)
            _ => return Ok(None),
        };
        // Read here, not handed over: of picks that come at once, the turn goes on on the one the
        // conversation is left on.
        let model = self.store.read(session).await?
            .and_then(|header| header.shared_fields().get("model").cloned())
            .and_then(|model| serde_json::from_value::<crate::session::ModelRef>(model).ok());
        let Some(model) = model else { return Ok(None) };
        // Saved first: a resident that takes the turn up goes on with it.
        let id = doing.turn().unwrap_or_default().to_owned();
        self.store.keep_switching(session, &id, &model).await?;
        match &turn {
            Switching::Turn(turn) => turn.switch_to(model),
            _ => state.conversation(session).switching = Some(model),
        }
        Ok(Some(Switched { turn, subagents: self.store.background().subagents_of(session) }))
    }

    /// Why a request for `session`'s line is refused now, if it is: an edit is under way.
    pub(super) fn line_refusal(&self, state: &mut State, session: &str) -> Option<io::Error> {
        let conversation = state.conversation(session);
        (conversation.editing
            || conversation.waiting_files.iter().any(|command| matches!(command, Command::EditResend { .. })))
        .then(|| refused("A message edit is under way."))
    }

    /// What a Stop takes back from the line: Send Now, and the answer to a card its turn asked
    /// (taken out, or kept until its agent says whether it took it if it's being handed over).
    pub(super) async fn stop_line(&self, state: &mut State, session: &str) -> io::Result<()> {
        state.conversation(session).waiting = None;
        state.conversation(session).routine_stopped = true;
        let handing: BTreeSet<_> = state.conversation(session).handing.keys().cloned().collect();
        let stopping = state.conversation(session).doing.turn().map(str::to_owned);
        let stopped = self.store.edit_line(session, move |line| {
            let mut changed = false;
            let mut removed = Vec::new();
            let mut pending = Vec::new();
            for input in &mut line.inputs {
                changed |= input.send_now;
                input.send_now = false;
                // A delayed answer can be steering into unrelated work. Hold it
                // like any other message when that work is stopped.
                if let Some(turn) = input.other.get("questionTurn").and_then(Value::as_str)
                    && Some(turn) != stopping.as_deref()
                {
                    continue;
                }
                if input.card_answer.is_some() && input.start_state.is_none() {
                    changed = true;
                    if input.steer_receipt.is_none() && !handing.contains(&input.id) {
                        removed.push(input.id.clone());
                    } else {
                        input.other.insert(STOPPED_ANSWER.into(), true.into());
                        input.held = false;
                        input.delivery = Delivery::Queue;
                        pending.push(input.id.clone());
                    }
                }
            }
            for id in &removed { line.take(id); }
            ((removed, pending), changed)
        }).await?;
        if let Some((removed, pending)) = stopped {
            for id in pending {
                if let Some(flag) = state.conversation(session).handing.get(&id) {
                    flag.cancelled.store(true, Ordering::SeqCst);
                }
            }
            for id in removed {
                let _ = self.events.send(InboxEvent::Cancelled { session: session.to_owned(), id });
            }
        }
        Ok(())
    }

    /// Access to a rented computer ended: nothing in `session`'s line is to go by itself (Send
    /// Now, a restart's mark, a start being prepared).
    pub(super) async fn revoke_line(&self, session: &str) {
        let _ = self.store.edit_line(session, |line| {
            let mut changed = line.stop_starts();
            for input in &mut line.inputs {
                changed |= input.send_now || input.held;
                input.send_now = false;
                input.held = false; // a restart marker is not permission to replay an expired turn
                if input.start_state == Some(StartState::Preparing) {
                    input.start_state = None; changed = true;
                }
            }
            ((), changed)
        }).await;
    }

    /// Taken now, when nothing runs; or once the turn under way ends, when it runs on the same
    /// agent (it begins its own only after finishing that one). Not while another agent works,
    /// as another maker starts or the conversation stops or goes.
    async fn own_turn(
        &self,
        state: &mut State,
        session: &str,
        provider: String,
        service_result: bool,
    ) -> bool {
        let closing = state.closing;
        let Ok(Some(header)) = self.store.read(session).await else {
            return false;
        };
        let fields = header.into_fields();
        if fields.get("revert").is_some_and(|value| !value.is_null()) {
            return false;
        }
        let model = match state.conversation(session).doing.live() {
            Some(live) if live.turn.control().model.provider == provider => {
                Some(live.turn.control().model.clone())
            }
            _ => self
                .store
                .maker_model(session, &provider)
                .await
                .ok()
                .flatten(),
        };
        let Some(model) = model else {
            return false;
        };
        let conversation = state.conversation(session);
        if closing || conversation.retired || conversation.editing || conversation.own.is_some()
            || conversation.decline_own || self.store.move_holds_line(session).await.unwrap_or(true)
        {
            return false;
        }
        let taken = match &conversation.doing {
            Doing::Idle => true,
            Doing::Running(live) => live.turn.control().model.provider == provider,
            Doing::Files => true,
            Doing::Starting { provider: starting, stop, .. } => {
                starting == &provider && !stop.is_cancelled()
            }
            Doing::Stopping(_) => false,
        };
        if taken {
            conversation.own = Some(OwnStart { model, service_result });
            Box::pin(self.advance(state, session, None)).await;
        }
        taken
    }

    /// The turn an agent began on its own, on the conversation's model, if that's still its
    /// agent's: its reply shows as any other, with no words of ours before it (its row, with none,
    /// marks where its turn begins). One that can't start here is stopped (nothing would show
    /// what it does), its asks with it.
    async fn start_own(&self, state: &mut State, session: &str, own: OwnStart) {
        let provider = own.model.provider.clone();
        // The provider may have offered this turn while the previous
        // one was still running, before the move was approved.
        if self.store.move_holds_line(session).await.unwrap_or(true)
            || self.begin_own(state, session, own).await.is_none()
        {
            self.discard_own(session, &provider).await;
        }
    }

    async fn begin_own(&self, state: &mut State, session: &str, own: OwnStart) -> Option<()> {
        let header = self.store.read(session).await.ok()??;
        let folder = header.directory().map(PathBuf::from)?;
        let mut fields = header.into_fields();
        if fields.get("revert").is_some_and(|value| !value.is_null()) {
            return None;
        }
        fields.insert(
            "model".into(),
            serde_json::to_value(&own.model).unwrap_or(Value::Null),
        );
        let id = crate::session_store::SessionStore::make_id("msg").ok()?;
        let (mut turn, policy) = turn_setup(
            &self.settings.home,
            folder,
            &fields,
            &id,
            TurnKind::AgentStarted,
        )
        .ok()?;
        self.bot_memory(session, &fields, &mut turn).await;
        turn.instructions = with_yours(&self.settings.home, self.store.instructions(session, &self.settings.home).await.unwrap_or_default());
        let shown = crate::session::Prompt {
            id: id.clone(),
            text: String::new(),
            files: Vec::new(),
            synthetic: true,
            card_answer: None,
        };
        let mut metadata = serde_json::Map::from_iter([("source".into(), "agent".into())]);
        if own.service_result {
            metadata.insert("kuvo".into(), serde_json::json!({"serviceResult": true}));
        }
        let note = crate::inbox::RowDetails { description: None, metadata: Some(metadata) };
        // (Said delivered once its row is written, as its turn starts.)
        self.spawn_start(
            state,
            session.to_owned(),
            turn,
            policy,
            Some(note),
            Some(shown),
            0,
        );
        Some(())
    }

    /// A summary of the conversation, first in line: it goes now, or once the
    /// turn under way ends. One asked for already is the same one.
    async fn compact(
        &self,
        state: &mut State,
        session: &str,
        automatic: bool,
    ) -> io::Result<Compacting> {
        if state.conversation(session).retired {
            return Err(missing(session));
        }
        let header = self
            .store
            .read(session)
            .await?
            .ok_or_else(|| missing(session))?;
        if header.parent().is_some() {
            return Err(refused(
                "A subagent's conversation can't be summarized: summarize the conversation that started it.",
            ));
        }
        let line = self
            .store
            .line(session)
            .await?
            .ok_or_else(|| missing(session))?;
        // (A turn whose end is written already is over.)
        let running = state
            .conversation(session)
            .doing
            .live()
            .filter(|live| !live.turn.is_finishing())
            .cloned();
        let summarizing = running.as_ref().is_some_and(|live| live.compacting);
        if !summarizing && !line.iter().any(Input::is_compaction) {
            let fields = header.into_fields();
            if let Some(why) = self
                .why_not_compact(session, &fields, running.is_some())
                .await
            {
                return Err(refused(&why));
            }
            let mut input = Input::new(
                crate::session_store::SessionStore::make_id("msg")?,
                String::new(),
                Vec::new(),
                Delivery::Steer,
            );
            input.other.insert("compact".into(), true.into());
            if automatic {
                input.other.insert("compactAutomatic".into(), true.into());
            }
            let saved = input.clone();
            self.store
                .edit_line(session, move |line| {
                    line.inputs.insert(0, saved);
                    ((), true)
                })
                .await?
                .ok_or_else(|| missing(session))?;
            let _ = self.events.send(InboxEvent::Enqueued {
                session: session.to_owned(),
                input: Box::new(input),
            });
        }
        if running.is_none() {
            // It starts as the resident hears the turn ended.
            state.conversation(session).go = true;
        }
        self.wake(state, session).await;
        let running = state
            .conversation(session)
            .doing
            .live()
            .filter(|live| !live.turn.is_finishing());
        Ok(match running {
            Some(live) if !live.compacting => Compacting::Waiting,
            _ => Compacting::Now,
        })
    }

    /// An agent that takes no "Summarize long conversations at" of its own (Antigravity): once a
    /// turn of its ends with the conversation past it, the conversation is summarized before
    /// what's next, as the others do by themselves.
    pub(super) async fn summarize_when_full(&self, state: &mut State, session: &str) {
        let Ok(Some(header)) = self.store.read(session).await else {
            return;
        };
        let fields = header.into_fields();
        let Some(provider) = fields
            .get("contextModel")
            .or_else(|| fields.get("model"))
            .and_then(|model| model["providerID"].as_str())
            .and_then(crate::accounts::Provider::of_model)
        else {
            return;
        };
        let kind = provider.kind;
        if !session_view::asked_at_limit(kind) {
            return;
        }
        let summarizes = self
            .agents
            .roster()
            .find(&provider)
            .is_some_and(|entry| entry.agent.compacts());
        let Some(context) = fields.get("context") else {
            return;
        };
        let bot = crate::bot_memory::bot_folder(&self.settings.home, session, &fields).is_some();
        let choice = session_view::Compaction::for_header(&self.settings.home, &fields, bot);
        let at = session_view::summarize_at(kind, context["window"].as_u64(), choice, summarizes);
        if at.is_some_and(|at| context["used"].as_u64().is_some_and(|used| used >= at))
            && let Err(error) = self.compact(state, session, true).await
        {
            eprintln!("Kuvo could not summarize {session} at its limit: {error}");
        }
    }

    /// Why the conversation can't be summarized now, in a sentence. `working`:
    /// its agent is at it, and will have something to summarize.
    pub(super) async fn why_not_compact(
        &self,
        session: &str,
        header: &serde_json::Map<String, Value>,
        working: bool,
    ) -> Option<String> {
        let nothing = || Some("There's nothing to summarize yet.".to_owned());
        let model = self
            .store
            .holding_model(session, header.get("model"))
            .await
            .ok()
            .flatten();
        let Some(provider) = model
            .as_ref()
            .and_then(|model| model["providerID"].as_str())
        else {
            return nothing();
        };
        let found = {
            let roster = self.agents.roster();
            crate::accounts::Provider::of_model(provider)
                .and_then(|parsed| roster.find(&parsed))
                .map(|entry| (entry.account.kind.display_name(), entry.agent.compacts()))
        };
        let Some((name, compacts)) = found else {
            return Some(
                "This model's agent isn't available: sign in to it in Settings › Accounts, or pick another model."
                    .into(),
            );
        };
        if !compacts {
            return Some(format!(
                "{name} can't summarize on request: it does so by itself when the conversation fills up."
            ));
        }
        // Its native state alone doesn't say whether it has seen this conversation.
        let started = self
            .store
            .has_seen(session, provider)
            .await
            .unwrap_or(false);
        if !working && !started {
            return Some(format!(
                "There's nothing to summarize yet: {name} hasn't started on this conversation."
            ));
        }
        // The next message makes the undo final, which takes what came after it.
        if header.get("revert").is_some_and(|revert| !revert.is_null()) {
            return Some(
                "Redo what you undid or send a message first: a summary now would be thrown away with it."
                    .into(),
            );
        }
        None
    }

    /// A message (yours, or a note from the app) in line: into the turn
    /// under way, now, or after it.
    async fn enqueue(
        &self,
        state: &mut State,
        session: &str,
        mut input: Input,
        handoff: Option<String>,
    ) -> io::Result<Option<PassOn>> {
        if state.conversation(session).retired {
            return Err(missing(session));
        }
        if state.conversation(session).editing
            || state
                .conversation(session)
                .waiting_files
                .iter()
                .any(|command| matches!(command, Command::EditResend { .. }))
        {
            return Err(refused("An edit is already under way."));
        }
        if input.synthetic.is_none() {
            message_origin::mark_unsaid(&mut input.metadata);
        }
        if let Some(header) = self.store.read(session).await? {
            if let Some(parent) = header.parent().filter(|id| !id.is_empty()).map(str::to_owned) {
                return self
                    .enqueue_child(state, session, &parent, header.into_fields(), input)
                    .await;
            }
            if header.shared_fields().get("metadata")
                .and_then(|metadata| metadata.pointer("/kuvo/messages/via"))
                .and_then(Value::as_str) == Some("none")
            {
                return Err(refused(&kuvo_store::helper_message_note(None)));
            }
        }
        let id = input.id.clone();
        let background = input.is_background_result();
        let handover = state.closing && input.delivery == Delivery::Queue;
        let (line, held, leave_queued) = if background || handover {
            // A late arrival must follow the same order as the handover.
            let (line, held, in_turn) = self.store.admitted_line(session).await?
                .ok_or_else(|| missing(session))?;
            let keep_queued = handover && (in_turn || line.is_empty() && self.store.move_holds_line(session).await?);
            (line, held, keep_queued)
        } else {
            (self.store.line(session).await?.ok_or_else(|| missing(session))?, Vec::new(), false)
        };
        // Sent twice (a retry after a timeout): once is enough.
        let starting = match &state.conversation(session).doing {
            Doing::Starting { id: starting, .. } => starting == &id,
            _ => false,
        };
        if let Some(waiting) = line.iter().find(|waiting| waiting.acknowledges(&id)) {
            if input.card_answer.is_some()
                && (waiting.text != input.text || waiting.card_answer != input.card_answer)
            {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "That question was answered already.",
                ));
            }
            // A previous rename could have been visible before its namespace
            // barrier failed. Confirm again before accepting the duplicate.
            if self.confirm(session, &id).await? {
                return Ok(None);
            }
        }
        if starting || self.store.has_message(session, &id).await? {
            if input.card_answer.is_some() {
                return Err(io::Error::new(
                    ErrorKind::AlreadyExists,
                    "That question was answered already.",
                ));
            }
            return Ok(None);
        }
        // (Sent as the resident makes way: kept for the next, which sends it.)
        if state.closing && !leave_queued {
            input.keep_for_next();
        }
        let routine = input.is_routine();
        let closing = state.closing;
        let conversation = state.conversation(session);
        // Decide here, alongside turn changes. Between native turns a question
        // may still be open, and only a routine continuation can resume it.
        let live_result = background && !closing
            && conversation.between_turns.upgrade().is_none()
            && match &conversation.doing {
                Doing::Starting { .. } => true,
                Doing::Running(live) => !live.turn.is_finishing(),
                _ => false,
            };
        if live_result {
            input.delivery = Delivery::Steer;
        }
        // Never append to a copy already being handed to an agent.
        let batch = if background {
            line.iter().find(|waiting| {
                waiting.is_background_result()
                    && waiting.steer_receipt.is_none()
                    && !waiting.edit_hold
                    && !held.contains(&waiting.id)
                    && !conversation.handing.contains_key(&waiting.id)
            }).map(|waiting| waiting.id.clone())
        } else {
            None
        };
        let into = match &conversation.doing {
            Doing::Running(live)
                if input.can_steer_now()
                    && !input.held
                    && (!routine || live_result)
                    && input.delivery != Delivery::Queue
                    && live.turn.accepts_steers()
                    && self.reaches(session, live, &input) =>
            {
                Some(live.clone())
            }
            _ => None,
        };
        // A turn whose end is written already is over, though the resident
        // hasn't heard yet: what comes now goes after it, as if nothing ran.
        let ended = match &conversation.doing {
            Doing::Running(live) | Doing::Stopping(live) => live.turn.is_finishing(),
            _ => false,
        };
        let nothing_runs = matches!(conversation.doing, Doing::Idle) || ended;
        // One nobody can settle any more waits for the person, maybe for ever: Kuvo's own word
        // doesn't wait behind it, and a later round of the same wake-up takes its place, as it does
        // that of one whose turn was turned away. (The earlier is in the conversation already, with
        // how its turn ended. One given to a turn under way isn't: it stays.)
        let left_there = |waiting: &Input| (!conversation.checking || conversation.left_to_person.contains(&waiting.id)
            || waiting.starts.as_ref().is_some_and(|start| start.if_absent == IfAbsent::Wait))
            && conversation.doing.turn() != Some(waiting.handoff_turn())
            && (waiting.begins_unanswered() || waiting.steer_receipt.as_ref().is_some_and(SavedReceipt::left_unconfirmed));
        let replaced: Vec<_> = line.iter().filter(|earlier| input.follows(earlier) && earlier.steer_receipt.is_none()
                && (left_there(earlier) || earlier.turned_away(conversation.doing.turn())))
            .map(|earlier| earlier.id.clone()).collect();
        let own = input.is_kuvos_own();
        // (Nothing waits behind a part that may not begin yet either.)
        let line: Vec<_> = line.into_iter().filter(|waiting| !replaced.contains(&waiting.id) && !(own && left_there(waiting))
            && self.may_begin(session, waiting)).collect();
        let after_stop = matches!(conversation.doing, Doing::Stopping(_));
        input.delivery = if into.is_some()
            || input.held
            || (!nothing_runs && input.delivery == Delivery::Steer)
            || (nothing_runs && !leave_queued && (input.delivery != Delivery::Queue || line.iter().all(Input::is_routine)))
        {
            Delivery::Steer
        } else {
            Delivery::Queue
        };
        let token = handoff;
        let mut saved = input.clone();
        // The ordinary idle send is selected immediately. Keep its restart
        // marker in the same durable write, not a second write at startup.
        if !leave_queued && !saved.is_compaction()
            && (nothing_runs && line.is_empty()
                || (ended || after_stop)
                    && input.delivery == Delivery::Steer
                    && input.can_steer_now())
        {
            saved.keep_for_next();
        }
        let left = replaced.clone();
        let (accepted, merged) = self
            .store
            .edit_line(session, move |line| {
                if let Some(token) = &token
                    && line.cancelled_handoffs.get(token).and_then(Value::as_str)
                        == Some(saved.id.as_str())
                {
                    return ((false, None), false);
                }
                if let Some(batch) = batch.and_then(|id| line.find_mut(&id)) {
                    batch.append_background_result(&saved);
                    if live_result {
                        batch.delivery = Delivery::Steer;
                        batch.held = false;
                    }
                    return ((true, Some(batch.clone())), true);
                }
                for earlier in &left {
                    line.leave(earlier, &Left::Began);
                }
                let at = crate::inbox::place_in_line(&line.inputs, &saved);
                line.inputs.insert(at, saved);
                ((true, None), true)
            })
            .await?
            .ok_or_else(|| missing(session))?;
        if !accepted {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "That handoff was cancelled.",
            ));
        }
        for id in replaced {
            let _ = self.events.send(InboxEvent::Cancelled { session: session.to_owned(), id });
        }
        let input = merged.unwrap_or(input);
        let delivery = input.delivery;
        if input.can_steer_now() && delivery == Delivery::Steer && !nothing_runs && into.is_none() {
            state.conversation(session).step_waiting = true;
        }
        let _ = self.events.send(InboxEvent::Enqueued {
            session: session.to_owned(),
            input: Box::new(input.clone()),
        });
        if routine {
            state.conversation(session).routine_stopped = false;
            if into.is_none() {
                if let Some((delay, at)) = next_news(std::iter::once(&input)) {
                    self.arm_timer(state, session, at, delay);
                }
                return Ok(None);
            }
        }
        if input.send_now {
            Box::pin(self.set_delivery(state, session, &id, Delivery::Steer, true, true, false)).await?;
        } else if let Some(live) = into {
            self.steer_now(state, session, live, input, SteerMode::CurrentTurn);
        } else if delivery == Delivery::Steer && !input.held {
            let conversation = state.conversation(session);
            if ended || after_stop {
                // This is a new explicit steer after Stop, not a previously held message.
                // It starts once the terminal row and repository capture have settled.
                conversation.go = true;
            }
            self.wake(state, session).await;
        }
        Ok(None)
    }

    fn remind_of_asks(&self, session: &str, input: &Input, prompt: &mut crate::session::Prompt) {
        if !prompt.synthetic && !input.is_background_result() && persons(input) {
            self.asks.remind(session, wrote(input), prompt);
        }
    }

    async fn enqueue_child(
        &self,
        state: &mut State,
        session: &str,
        parent: &str,
        fields: serde_json::Map<String, Value>,
        mut input: Input,
    ) -> io::Result<Option<PassOn>> {
        use crate::subagent::Messages;
        let parent_state = state.conversation(parent);
        if parent_state.retired
            || parent_state.editing
            || parent_state
                .waiting_files
                .iter()
                .any(|command| matches!(command, Command::EditResend { .. }))
        {
            return Err(refused(
                "The conversation that started this subagent is being edited or deleted.",
            ));
        }
        // (Read from the conversation as a whole: one kept without metadata, a model or a title
        // has none, and never stops its computer's conversations.)
        let fields = Value::Object(fields);
        // A child can solicit an answer even when it takes no unsolicited messages.
        // Never pass a card answer on to the parent.
        let route = if input.card_answer.is_some() {
            Messages::Direct
        } else {
            serde_json::from_value::<Messages>(fields["metadata"]["kuvo"]["messages"].clone())
                .unwrap_or_else(|_| Messages::None {
                    note: kuvo_store::helper_message_note(None),
                })
        };
        match route {
            Messages::None { .. } => {
                let parent = self.store.read(parent).await?;
                let title = parent.as_ref().and_then(|header| header.shared_fields().get("title")).and_then(Value::as_str);
                return Err(refused(&kuvo_store::helper_message_note(title)));
            }
            Messages::Direct | Messages::Parent => {}
        }
        if self.store.has_message(session, &input.id).await?
            || input.card_answer.is_none()
                && self.store.line(session).await?.unwrap_or_default().iter().any(|waiting| waiting.id == input.id)
        {
            return Ok(None);
        }
        let provider = fields["model"]["providerID"].as_str().ok_or_else(|| {
            refused(
                "This subagent's agent isn't connected: write to the conversation that started it.",
            )
        })?;
        let name = crate::accounts::Provider::of_model(provider)
            .map(|provider| provider.kind.display_name())
            .unwrap_or("Its agent");
        let parent_header = self.store.read(parent).await?.ok_or_else(|| {
            refused(
                "This subagent's agent isn't connected: write to the conversation that started it.",
            )
        })?;
        if matches!(route, Messages::Direct) {
            self.arm_idle(state, parent);
            let thread=self.thread(parent,provider).await.map_err(|_|refused("This subagent's agent isn't connected: write to the conversation that started it."))?;
            let send=thread.child_input(session, input.card_answer).await?.ok_or_else(||refused(&format!("{name} has let this subagent go: write to the conversation that started it, which can pick it up again.")))?;
            input.delivery = Delivery::Steer;
            let mut prompt = input.prompt();
            self.remind_of_asks(session, &input, &mut prompt);
            let resume = crate::subagent::ResumeChild {
                store: self.store.clone(),
                feed: self.agents.feed().clone(),
                id: session.into(),
                parent: parent.into(),
                thread: thread.clone(),
            };
            if input.card_answer.is_some() {
                let in_flight = &mut state.conversation(parent).child_inputs;
                if in_flight.contains(&input.id) {
                    return Err(io::Error::new(ErrorKind::AlreadyExists, "That answer is being sent."));
                }
                // (In its line before it's sent, for the turn that reads it. Its card stands until
                // the agent takes it, and a restart before then leaves only that.)
                self.hold_for_child(session, &input, provider).await?;
                let accepted = match send(prompt, resume).await {
                    Ok(accepted) => accepted,
                    Err(error) => {
                        self.not_with_child(session, &input.id).await;
                        return Err(error);
                    }
                };
                in_flight.insert(input.id.clone());
                return Ok(Some(PassOn::ChildAnswer { parent: parent.into(), input, accepted }));
            }
            // The child hasn't accepted the message until the native reply arrives.
            self.hold_for_child(session, &input, provider).await?;
            let _ = self.events.send(InboxEvent::Enqueued {
                session: session.into(),
                input: Box::new(input.clone()),
            });
            let name = name.to_owned();
            let answer = send(prompt, resume.clone()).await;
            state
                .conversation(parent)
                .child_inputs
                .insert(input.id.clone());
            let id = input.id;
            let commands = self.commands.clone();
            let parent = parent.to_owned();
            let (service, child) = (self.clone(), session.to_owned());
            tokio::spawn(async move {
                use crate::subagent::ChildTook;
                let took = match answer {
                    Ok(answer) => answer.await.ok().and_then(Result::ok),
                    Err(_) => None,
                };
                // (One it turned down isn't told it later: the note below asks you to write elsewhere.)
                if took == Some(ChildTook::Later) {
                    service.with_child(&child, &id).await;
                } else if !service.record_taken(&child, &id, Left::Began).await {
                    eprintln!("Kuvo could not keep a subagent's message in {child}.");
                }
                let taken = took.is_some_and(|took| took != ChildTook::No);
                if let Some(commands) = commands.upgrade() {
                    let _ = commands
                        .send(Command::ChildInputFinished { parent, id })
                        .await;
                }
                if !taken {
                    let _=resume.notice(format!("{name} didn't take that message: write to the conversation that started it.")).await;
                }
            });
            return Ok(None);
        }
        if Value::Object(parent_header.into_fields())["model"]["providerID"].as_str() != Some(provider) {
            return Err(refused(&format!(
                "{name} no longer runs the conversation that started this subagent: write to it there."
            )));
        }
        if state.conversation(parent).retired {
            return Err(missing(parent));
        }
        let prompt = input.prompt();
        let paths = prompt
            .files
            .iter()
            .filter_map(|file| file.path.as_ref())
            .map(|path| format!("- {}", path.display()))
            .collect::<Vec<_>>();
        let text = if paths.is_empty() {
            prompt.text
        } else {
            format!("{}\n\nAttached files:\n{}", prompt.text, paths.join("\n"))
        };
        let running = state
            .conversation(parent)
            .doing
            .live()
            .is_some_and(|live| !live.turn.is_finishing());
        self.arm_idle(state, parent);
        let thread = self.thread(parent, provider).await.map_err(|_| {
            refused(
                "This subagent's agent isn't connected: write to the conversation that started it.",
            )
        })?;
        let note=thread.relay_note(session,text,running).await?.ok_or_else(||refused(&format!("{name} doesn't know this subagent any more: write to the conversation that started it.")))?;
        input.delivery = Delivery::Steer;
        let _ = self.events.send(InboxEvent::Enqueued {
            session: session.into(),
            input: Box::new(input.clone()),
        });
        let row = self.record(session, &input).await?;
        self.delivered(session, &input.id, row).await;
        let title = fields["title"].as_str().unwrap_or("its subagent");
        let mut relay = Input::new(
            crate::session_store::SessionStore::make_id("msg")?,
            note,
            vec![],
            Delivery::Steer,
        );
        relay.synthetic = Some(crate::inbox::Synthetic {
            description: Some(format!("Your message for “{title}”")),
            metadata: serde_json::json!({"kuvo":{"relayedTo":session}})
                .as_object()
                .cloned(),
        });
        state.conversation(parent).relays.insert(
            relay.id.clone(),
            Relay {
                child: session.into(),
                provider: provider.into(),
            },
        );
        Ok(Some(PassOn::Parent { parent: parent.to_owned(), input: relay }))
    }
    async fn relay_held(&self, state: &mut State, session: &str, id: &str, cancelled: bool) {
        let relay = if cancelled {
            state.conversation(session).relays.remove(id)
        } else {
            state.conversation(session).relays.get(id).cloned()
        };
        if let Some(relay) = relay {
            let text = if cancelled {
                "Your message wasn't passed on: it was taken back."
            } else {
                "Your message hasn't been passed on yet: it waits in the conversation that started it."
            };
            self.notice(relay.child, text.into());
        }
    }

    /// `text` noted in the subagent's conversation `child`, off the actor (`notices`): it never
    /// waits on a conversation another writer holds (#5604).
    fn notice(&self, child: String, text: String) {
        let _ = self.notices.send((child, text));
    }
    pub(super) async fn settle_relays(
        &self,
        state: &mut State,
        session: &str,
        live: Option<&Live>,
    ) {
        let ids = state
            .conversation(session)
            .relays
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for id in ids {
            if !self.store.has_message(session, &id).await.unwrap_or(false) {
                continue;
            }
            let Some(relay) = state.conversation(session).relays.remove(&id) else {
                continue;
            };
            let passed = match live {
                Some(live) if live.turn.control().model.provider == relay.provider => live
                    .turn
                    .control()
                    .thread
                    .passed_on(&relay.child)
                    .await
                    .unwrap_or(false),
                _ => false,
            };
            if !passed {
                let name = crate::accounts::Provider::of_model(&relay.provider)
                    .map(|provider| provider.kind.display_name())
                    .unwrap_or("Its agent");
                self.notice(relay.child, format!("{name} didn't pass your message on: write to the conversation that started it."));
            }
        }
    }

    /// Hand a message to the turn under way, at its next step. One the agent
    /// takes is sent even if its turn ends then or you cancel it meanwhile.
    fn steer_now(&self, state: &mut State, session: &str, live: Live, input: Input, mode: SteerMode) {
        if self.store.background().completion_routed(session) && agent_letter(&input) {
            // Automatic queue release can mark the lead's next letter Steer while
            // the gathered completion is answering. Keep it a distinct request.
            state.conversation(session).step_waiting = true;
            return;
        }
        let handing = Arc::new(Handing::default());
        let earlier: Vec<_> = state.conversation(session).handing.keys().cloned().collect();
        state
            .conversation(session)
            .handing
            .insert(input.id.clone(), handing.clone());
        let store = self.store.clone();
        let control = live.turn.control();
        let commands = self.commands.clone();
        let service = self.clone();
        let session = session.to_owned();
        tokio::spawn(async move {
            let mut prompt = input.prompt();
            // An automatic result is never a person's answer to an open question.
            prompt.synthetic |= input.is_background_result();
            service.say_of_the_person(&input, &mut prompt);
            service.say_of_job(&session, &input, &mut prompt, Some(&earlier)).await;
            service.remind_of_asks(&session, &input, &mut prompt);
            let mut receipt = None;
            let mut handed = !handing.cancelled.load(Ordering::SeqCst);
            if handed {
                let mut native = live.turn.steer_receipt(&prompt, control.replay_from).await;
                // A routine continuation will start a new native turn. Its ID
                // isn't known until acceptance, so require positive evidence.
                if mode == SteerMode::ResumeRoutine && let Some(receipt) = &mut native {
                    receipt.turn.clear();
                }
                let unconfirmed = native.as_ref().is_none_or(|receipt| receipt.turn.is_empty());
                let saved = SavedReceipt {
                    provider: control.model.provider.clone(),
                    receipt: native
                        .unwrap_or_else(|| crate::session::SteerReceipt {
                            thread: String::new(),
                            turn: String::new(),
                            message: input.id.clone(),
                            holder: None,
                        })
                        .into(),
                    unconfirmed,
                    order: None,
                    under_way: true,
                    taken: false,
                    missed: false,
                };
                let id = input.id.clone();
                let keep = saved.clone();
                let flag = handing.clone();
                // Saved before it's sent: a crash between the two is settled
                // by the receipt, never by sending it again.
                handed = store
                    .edit_line(&session, move |line| match line.find_mut(&id) {
                        Some(waiting) if !flag.cancelled.load(Ordering::SeqCst) && !stopped_answer(waiting) => {
                            if let Some(holder) = &keep.receipt.holder {
                                // COMPAT(2027-03-11): Older readers keep unknown input fields but may
                                // rewrite their narrower receipt object.
                                // Goes when all supported peers, clients and rollback releases use the replacement.
                                waiting.other.insert(
                                    "askAnswerHolder".into(),
                                    Value::String(holder.clone()),
                                );
                            }
                            waiting.steer_receipt = Some(keep);
                            (true, true)
                        }
                        _ => (false, false),
                    })
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or(false);
                receipt = handed.then_some(saved);
            }
            let answer = if handed {
                let result = match mode {
                    SteerMode::CurrentTurn => {
                        let (given, was_given) = tokio::sync::oneshot::channel();
                        let steer = live.turn.steer(prompt, control.replay_from, given);
                        tokio::pin!(steer);
                        tokio::select! {
                            biased;
                            answer = &mut steer => answer,
                            Ok(()) = was_given => {
                                // (Said before the waits end: one that begins now sees it.)
                                handing.given.store(true, Ordering::SeqCst);
                                if wrote(&input) {
                                    store.person_waits().tell(&session);
                                }
                                steer.await
                            }
                        }
                    }
                    SteerMode::ResumeRoutine => live.turn.resume_routine(prompt, control.replay_from).await,
                };
                result.unwrap_or_else(|_| {
                    // A transport error after handing off is not a refusal.
                    Steer::InDoubt(receipt.as_ref().expect("saved handoff").receipt.clone().into())
                })
            } else {
                Steer::Declined
            };
            if let Some(commands) = commands.upgrade() {
                let _ = commands
                    .send(Command::Steered(Box::new(Steered {
                        session,
                        turn: live.id,
                        input,
                        provider: control.model.provider.clone(),
                        receipt,
                        answer,
                        handing,
                    })))
                    .await;
            }
        });
    }

    pub(super) async fn steered(&self, state: &mut State, steered: Steered) {
        let Steered {
            session,
            turn,
            input,
            provider,
            receipt,
            answer,
            handing,
        } = steered;
        let conversation = state.conversation(&session);
        conversation.handing.remove(&input.id);
        if conversation.retired {
            return;
        }
        let id = input.id.clone();
        let Ok(Some(line)) = self.store.line(&session).await else {
            return;
        };
        // Gone: its agent has read it already, or the conversation is being deleted.
        let gone = !line.iter().any(|waiting| waiting.id == id);
        // (Where it was given before it was read, it ended the waits then: one since is another.)
        let given = handing.given.load(Ordering::SeqCst);
        if gone && !given && wrote(&input) {
            self.store.person_waits().tell(&session);
        }
        let taken = match answer {
            _ if gone => true,
            Steer::Accepted => true,
            Steer::Declined => false,
            Steer::InDoubt(native) => {
                let better = receipt.is_none() || receipt.as_ref().is_some_and(|saved| saved.unconfirmed)
                    && !native.thread.is_empty() && !native.turn.is_empty();
                // (The one saved before the handoff, no longer its turn's: it's settled from here.)
                let kept = receipt.map(|saved| SavedReceipt { under_way: false, ..saved });
                let saved = if better {
                    Some(SavedReceipt {
                        provider,
                        receipt: native.into(),
                        unconfirmed: false,
                        order: None,
                        under_way: false,
                        taken: false,
                        missed: false,
                    })
                } else {
                    kept
                };
                if let Some(saved) = saved {
                    let id = id.clone();
                    let _ = self
                        .store
                        .edit_line(&session, move |line| match line.find_mut(&id) {
                            Some(waiting) => {
                                if let Some(holder) = &saved.receipt.holder {
                                    waiting.other.insert(
                                        "askAnswerHolder".into(),
                                        Value::String(holder.clone()),
                                    );
                                }
                                waiting.steer_receipt = Some(saved);
                                ((), true)
                            }
                            None => ((), false),
                        })
                        .await;
                }
                self.check_steers_soon(state, &session);
                return;
            }
        };
        if !taken && line.iter().any(|waiting| waiting.id == id && stopped_answer(waiting)) {
            // A confirmed refusal after Stop is safe to cancel. An uncertain
            // handoff took the branch above; an accepted one is still recorded.
            let wanted = id.clone();
            match self.store.edit_line(&session, move |line| {
                let removed = line.find(&wanted).is_some_and(stopped_answer);
                if removed { line.take(&wanted); }
                (removed, removed)
            }).await {
                Ok(Some(true)) => {
                    let _ = self.events.send(InboxEvent::Cancelled { session: session.clone(), id });
                    Box::pin(self.advance(state, &session, None)).await;
                }
                Err(error) => {
                    eprintln!("Kuvo could not cancel the refused answer in {session}: {error}");
                    self.check_steers_soon(state, &session);
                }
                _ => {}
            }
            return;
        }
        if !taken && receipt.is_some() {
            let id = id.clone();
            let cleared = self
                .store
                .edit_line(&session, move |line| match line.find_mut(&id) {
                    Some(waiting) => {
                        waiting.steer_receipt = None;
                        ((), true)
                    }
                    None => ((), false),
                })
                .await;
            if cleared.is_err() {
                self.check_steers_soon(state, &session);
                return;
            }
        }
        let cancelled = handing.cancelled.load(Ordering::SeqCst);
        let immediate = line.iter().find(|input| input.id == id).is_some_and(|input| input.send_now);
        let succeeded = self.last_succeeded(&session).await;
        let conversation = state.conversation(&session);
        // Its turn ended meanwhile, or is ending: it goes next as you asked
        // (Send Now), or as after a turn that went through; otherwise it
        // waits, held (Stop, an error).
        let next = !taken
            && !cancelled
            && !matches!(
                conversation.doing,
                Doing::Running(_) | Doing::Starting { .. }
            )
            && (conversation.go
                || (!matches!(conversation.doing, Doing::Stopping(_)) && succeeded));
        if matches!(conversation.doing, Doing::Idle) && conversation.handing.is_empty() {
            conversation.go = next;
        }
        if !taken {
            if cancelled {
                let _ = self.cancel(state, &session, &id, true).await;
            } else if immediate {
                let _ = self
                    .set_delivery(state, &session, &id, Delivery::Steer, false, true, false)
                    .await;
                if input.card_answer.is_some() {
                    // A native refusal (not an uncertain receipt) can mean
                    // Codex hasn't entered its sleep yet. Retry the durable
                    // answer rather than waiting for a step a sleep won't emit.
                    let commands = self.commands.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(CHECK_STEERS).await;
                        if let Some(commands) = commands.upgrade() {
                            let _ = commands
                                .send(Command::RetryAnswer { session, id, turn })
                                .await;
                        }
                    });
                }
            } else if next {
                Box::pin(self.advance(state, &session, None)).await;
            } else if matches!(&state.conversation(&session).doing, Doing::Running(live)
                if live.id == turn && !live.turn.control().thread.takes_steers())
            {
                // An agent that takes a message only at some moments said not now (Antigravity,
                // already answering another while it waits on what it left running): it goes at
                // the next, or after the turn, as a steer still.
                state.conversation(&session).step_waiting = true;
            } else {
                let _ = self
                    .set_delivery(state, &session, &id, Delivery::Queue, false, false, false)
                    .await;
                self.relay_held(state, &session, &id, false).await;
            }
            return;
        }
        // Its agent has it, and says in its turn when it reads it: until then it's in line, its row
        // not in the conversation. (Where its turn ended without it meanwhile, its agent is asked.)
        if !gone {
            if !self.mark_taken(&session, &id, true, !given).await {
                self.check_steers_soon(state, &session);
                return;
            }
            if receipt.as_ref().is_some_and(|saved| saved.receipt.thread.is_empty()) {
                state.conversation(&session).accepted_without_receipt.insert(id);
            }
        }
        Box::pin(self.settle_taken(state, &session)).await;
    }

    /// Ask about anything left by the writer, as after a restart. Where the
    /// agent has no receipt, its live acknowledgement is its final answer.
    async fn settle_taken(&self, state: &mut State, session: &str) {
        let closing = state.closing;
        let conversation = state.conversation(session);
        if closing || conversation.retired || !matches!(conversation.doing, Doing::Idle)
            || self.store.background().has_child(session)
        {
            return;
        }
        let Ok(Some(line)) = self.store.line(session).await else { return };
        let accepted = std::mem::take(&mut conversation.accepted_without_receipt);
        let mut asked = Vec::new();
        for input in line {
            let Some(saved) = input.steer_receipt.filter(|saved| saved.taken && saved.under_way) else { continue };
            if !saved.missed && saved.receipt.thread.is_empty() && accepted.contains(&input.id) {
                if !self.record_taken(session, &input.id, Left::Accepted(saved.provider)).await {
                    state.conversation(session).accepted_without_receipt.insert(input.id);
                    self.check_steers_soon(state, session);
                }
            } else {
                asked.push(input.id);
            }
        }
        if !asked.is_empty() {
            if let Err(error) = self.store.steers_ended(session, Vec::new(), asked).await {
                eprintln!("Kuvo could not mark the messages to check in {session}: {error}");
            }
            self.check_steers_soon(state, session);
        }
    }

    pub(super) async fn retry_answer(&self, state: &mut State, session: &str, id: &str, turn: &str) {
        if !matches!(&state.conversation(session).doing, Doing::Running(live) if live.id == turn && !live.turn.is_finishing()) {
            return;
        }
        if self.store.line(session).await.is_ok_and(|line| line.is_some_and(|line| line.iter().any(|input| {
            input.id == id && input.card_answer.is_some() && input.send_now && !stopped_answer(input)
        }))) {
            let _ = Box::pin(self.set_delivery(state, session, id, Delivery::Steer, true, true, false)).await;
        }
    }

    /// `id` taken from `session`'s line into its conversation, its row there by now (`row`; none
    /// for a summary), and said delivered (`InboxEvent::Delivered`) then, never before: whoever
    /// hears it reads the conversation with the message in it, and the line without. Whether it
    /// left now (it was still in the line).
    pub(super) async fn leave_line(
        &self,
        session: &str,
        id: &str,
        row: Value,
        how: Left,
    ) -> io::Result<bool> {
        // The writer announces its staged row exactly once, even if Stop
        // already retired the input while the snapshot was being captured.
        let staged = matches!(how, Left::Starts(_));
        let taken = id.to_owned();
        let left = self
            .store
            .edit_line(session, move |line| {
                let removed = line.leave(&taken, &how);
                (removed, removed)
            })
            .await?
            == Some(true);
        if left || staged {
            self.delivered(session, id, row).await;
        }
        Ok(left)
    }

    /// A message for a subagent, in its own line while the native call is in flight.
    async fn hold_for_child(&self, child: &str, input: &Input, provider: &str) -> io::Result<()> {
        let mut input = input.clone();
        input.steer_receipt = Some(SavedReceipt {
            provider: provider.to_owned(),
            receipt: crate::session::SteerReceipt {
                thread: String::new(),
                turn: String::new(),
                message: input.id.clone(),
                holder: None,
            }.into(),
            unconfirmed: true,
            order: None,
            under_way: true,
            taken: false,
            missed: false,
        });
        self.store.edit_line(child, move |line| {
            line.take(&input.id);
            line.inputs.push(input);
            ((), true)
        }).await?.ok_or_else(|| missing(child))
    }

    /// The subagent's turn took it: read where that turn says so.
    async fn with_child(&self, child: &str, id: &str) {
        if !self.mark_taken(child, id, true, true).await {
            return;
        }
        // (Looked at a moment after: a turn that ended meanwhile didn't find the mark.)
        tokio::time::sleep(CHECK_STEERS).await;
        if !self.store.background().has_child(child) {
            self.record_taken(child, id, Left::Refused).await;
        }
    }

    /// It never went to the subagent, or nobody can say: its question's card still stands.
    async fn not_with_child(&self, child: &str, id: &str) {
        let wanted = id.to_owned();
        let left = self.store.edit_line(child, move |line| {
            let left = line.take(&wanted).is_some();
            (left, left)
        }).await;
        if matches!(left, Ok(Some(true))) {
            let _ = self.events.send(InboxEvent::Cancelled { session: child.to_owned(), id: id.to_owned() });
        }
    }

    /// What an earlier resident left in a subagent's line: with its turn while that goes on, in
    /// the conversation once it's over, for its next turn if it never said it read it. An answer
    /// nobody took goes, its card still open. Whether any is left.
    async fn settle_child_line(&self, child: &str, line: Vec<Input>) -> bool {
        if self.store.background().has_child(child) {
            return true;
        }
        for input in line {
            let Some(receipt) = &input.steer_receipt else { continue };
            let Ok(recorded) = self.store.has_message(child, &input.id).await else { return true };
            if recorded || receipt.taken {
                let how = if receipt.missed || !recorded { Left::Refused } else { Left::Began };
                if self.finish_delivery(child, &input, how, recorded).await.is_err() {
                    return true;
                }
            } else if input.card_answer.is_some() {
                self.not_with_child(child, &input.id).await;
            } else if receipt.under_way {
                // No card to retry from. Leave the unconfirmed message for its sender.
                if self.store.edit_line(child, move |line| {
                    let saved = line.find_mut(&input.id).and_then(|m| m.steer_receipt.as_mut());
                    let Some(saved) = saved.filter(|r| !r.taken && r.under_way) else { return ((), false) };
                    saved.under_way = false;
                    ((), true)
                }).await.is_err() {
                    return true;
                }
            }
        }
        false
    }

    /// Notes that the turn under way has the message, read once it says so. False where it isn't
    /// in line any more (read already), or that couldn't be saved. `just_now`: only while it's being
    /// handed over, as a turn that ended meanwhile has left it to be asked about. `ends_waits`: the
    /// person's ends a call that waits for them.
    async fn mark_taken(&self, session: &str, id: &str, just_now: bool, ends_waits: bool) -> bool {
        let id = id.to_owned();
        let marked = self.store.edit_line(session, move |line| {
            let Some(input) = line.find_mut(&id) else { return (None, false) };
            let person = wrote(input);
            let receipt = input.steer_receipt.as_mut().filter(|receipt| !just_now || receipt.under_way);
            let found = receipt.is_some();
            if let Some(receipt) = receipt {
                receipt.under_way = true;
                receipt.taken = true;
            }
            (found.then_some(person), found)
        }).await;
        let Ok(Some(Some(person))) = marked else { return false };
        // It's read once its agent's step is over: one that waits for the person ends now.
        if person && ends_waits {
            self.store.person_waits().tell(session);
        }
        true
    }

    /// Whether a message goes into the turn under way: where its agent takes one, and the person's
    /// where a call of Kuvo's own waits for them, which it then answers.
    fn reaches(&self, session: &str, live: &Live, input: &Input) -> bool {
        live.turn.control().thread.takes_steers() || wrote(input) && self.store.person_waits().holds(session)
    }

    /// A call of Kuvo's own began to wait for the person in `session`: what they wrote before it did
    /// (sent as the agent was about to ask, or before Kuvo started again) ends it at once.
    pub(super) async fn waits_for_person(&self, state: &mut State, session: &str) {
        let Ok(Some((line, held, _))) = self.store.admitted_line(session).await else { return };
        let handing = &state.conversation(session).handing;
        if line.iter().any(|input| wrote(input) && (input.steer_receipt.as_ref().is_some_and(|receipt| receipt.taken)
            || handing.get(&input.id).is_some_and(|handing| handing.given.load(Ordering::SeqCst)))) {
            self.store.person_waits().tell(session);
            return;
        }
        if !line.iter().any(|input| wrote(input) && input.delivery == Delivery::Steer && !held.contains(&input.id)) {
            return;
        }
        let conversation = state.conversation(session);
        conversation.step_waiting = true;
        if let Some(turn) = conversation.doing.turn().map(str::to_owned) {
            self.step_boundary(state, session, &turn).await;
        }
    }

    /// A message its agent took, in a turn that's over: its row is written now, unless the turn's
    /// writer did, and it leaves the line. The row first: what's in the conversation is never sent
    /// again. False where it couldn't be saved.
    async fn record_taken(&self, session: &str, id: &str, how: Left) -> bool {
        let Ok(Some(line)) = self.store.line(session).await else { return false };
        let Some(input) = line.into_iter().find(|input| input.id == id) else { return true };
        let Ok(recorded) = self.store.has_message(session, id).await else { return false };
        self.finish_delivery(session, &input, how, recorded).await.is_ok()
    }

    // The transcript and queue are separate stores. A committed steer row
    // is the receipt even if the queue still has its pre-crash copy.
    async fn finish_delivery(&self, session: &str, input: &Input, how: Left, recorded: bool) -> io::Result<()> {
        // (Cut short between the two, a row alone would say that its agent read it.)
        if matches!(how, Left::Refused) && !recorded {
            self.store.steers_ended(session, vec![input.id.clone()], Vec::new()).await?;
        }
        let row = if recorded { input.row() } else { self.record(session, input).await? };
        self.leave_line(session, &input.id, row, how).await.map(drop)
    }

    /// Takes a message out of the line for the turn that wrote its row.
    pub(super) fn reads(&self) -> crate::session_store::ReadMessages {
        let service = self.clone();
        Arc::new(move |session, id, row, how| {
            let service = service.clone();
            Box::pin(async move { service.leave_line(&session, &id, row, how).await.map(drop) })
        })
    }

    /// The message's row written in its conversation, before it leaves the line (a crash between
    /// can't send it again: what's in the transcript doesn't go). The row written.
    async fn record(&self, session: &str, input: &Input) -> io::Result<Value> {
        let row = input.row();
        if input.synthetic.is_none() && let Err(error) = self.store.files_unsure(session, &input.id).await {
            eprintln!("Kuvo could not note a message without its files in {session}: {error}");
        }
        if self
            .store
            .write_messages(session, vec![row.clone()])
            .await?
        {
            Ok(row)
        } else {
            Err(missing(session))
        }
    }

    /// Said of a message in its conversation now, and not in its line (any more): its row is
    /// there to read.
    pub(super) async fn delivered(&self, session: &str, id: &str, mut row: Value) {
        if row["type"] == "user" {
            if row.pointer("/metadata/kuvo/note").is_none()
                && row.pointer("/metadata/kuvo/wake").is_none()
                && let Some(text) = row["text"].as_str()
            {
                let original = row.pointer("/metadata/kuvo/routineOriginalBytes").and_then(Value::as_u64);
                self.queue_choice(session, before_routine_news(text, original)).await;
            }
            // (As a transcript read says it: the files it carries, each the box keeps with its
            // address, never kept in the row. One just sent keeps its parts.)
            let parts = kuvo_store::message_files::kept_parts(row.get("metadata")).cloned();
            let kept = kuvo_store::message_files::Kept::of_home(&self.settings.home);
            kuvo_store::message_files::mark(&mut row, parts.as_ref(), &kept).await;
            if kuvo_store::message_files::carries(&row) && row.pointer("/metadata/kuvo/wake").is_none() {
                match self.store.title_from_message(session, &row).await {
                    Ok(Some(title)) => self.tell(session)(crate::turn_told::Told::Renamed(title)),
                    Ok(None) => {}
                    Err(error) => eprintln!("Kuvo could not save the conversation title: {error}"),
                }
            }
            row["canEdit"] = serde_json::json!(
                self.store
                    .edit_available(session, id, true)
                    .await
                    .unwrap_or(false)
            );
        }
        let _ = self.events.send(InboxEvent::Delivered {
            session: session.to_owned(),
            id: id.to_owned(),
            row,
        });
    }

    /// Remember an explicit user instruction before its turn starts (or as a
    /// steer is delivered). The marker goes with the conversation when moved.
    async fn queue_choice(&self, session: &str, text: &str) {
        use kuvo_store::queue_session::{self, KEY, DISABLED};
        if let Some(enabled) = queue_session::choice(text) {
            if let Err(error) = self.store.set_instruction(
                session, KEY, (!enabled).then(|| DISABLED.to_owned())
            ).await {
                eprintln!("Kuvo could not save the conversation's Work Queue choice: {error}");
            }
        }
    }

    pub(super) fn release_recovery(&self, state: &mut State, session: &str) {
        let conversation = state.conversation(session);
        if conversation.recovery_wait.take().is_none() { return; }
        conversation.checking = false;
        conversation.unrestored = false;
        conversation.replay_with_parent = false;
        super::update::stopped_restoring(&self.restoring, session);
        if let Some(pending) = conversation.recovering.take() {
            for turn in pending.adopted { self.let_go(turn); }
        }
    }

    pub(super) fn check_steers_soon(&self, state: &mut State, session: &str) {
        let conversation = state.conversation(session);
        if conversation.checking {
            return;
        }
        let delay = if conversation.recovering.is_some() || conversation.unrestored {
            let now = tokio::time::Instant::now();
            let (until, delay) = conversation.recovery_wait.get_or_insert((now + Duration::from_secs(180), CHECK_STEERS));
            let wait = (*delay).min(until.saturating_duration_since(now));
            *delay = (*delay * 2).min(Duration::from_secs(15));
            wait
        } else { CHECK_STEERS };
        conversation.checking = true;
        let commands = self.commands.clone();
        let session = session.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            // (A resident that has stopped leaves it to the next.)
            if let Some(commands) = commands.upgrade() {
                let _ = commands.send(Command::CheckSteers { session }).await;
            }
        });
    }

    /// What `check_steers_soon` waited for, by the turn there is now: one that has started since,
    /// or is still starting after a restart, has what its agent took.
    pub(super) async fn check_steers(&self, state: &mut State, session: String) {
        let Some(c) = state.conversations.get(&session).filter(|c| c.checking) else { return };
        if c.recovery_wait.is_some_and(|(until, _)| tokio::time::Instant::now() >= until) && !state.closing {
            self.release_recovery(state, &session);
            state.conversation(&session).recovery_failed = true;
            let text = "Kuvo couldn’t reopen this conversation after restarting. Check that its files are readable and try again.";
            // A system row cannot itself become an unfinished prompt on
            // the next restart. Show the notice even if the disk still fails.
            if let Ok(id) = crate::session_store::SessionStore::make_id("msg") {
                let row = serde_json::json!({"type":"system","id":id,"text":text,
                    "time":{"created":kuvo_store::now_ms_u64()},"metadata":{"kuvo":{"notice":true}}});
                let _ = self.store.write_messages(&session, vec![row]).await;
            }
            self.agents.feed().emit_from("session.synthetic", serde_json::json!({
                "sessionID":session,"text":text,"metadata":{"kuvo":{"notice":true}}
            }), None);
            return;
        }
        if state.conversation(&session).recovering.is_some() {
            let conversation = state.conversation(&session);
            conversation.checking = false;
            if conversation.retired || state.closing {
                return;
            }
            let header = self.store.read(&session).await;
            let child = matches!(&header, Ok(Some(header)) if header.parent().is_some());
            if header.is_err() || self.recover_saved(&session, child).await.is_err() {
                self.check_steers_soon(state, &session);
                return;
            }
            let pending = state.conversation(&session).recovering.take().expect("pending recovery");
            let (mut resumed, retried) = self.take_up(state, *pending, false).await;
            if state.conversation(&session).recovering.is_some() { return; }
            state.conversation(&session).recovery_wait = None;
            if std::mem::take(&mut state.conversation(&session).replay_with_parent) {
                resumed.insert(session.clone());
            }
            if let Ok(Some(header)) = header {
                Box::pin(self.wake_saved(state, &resumed, &retried, vec![header])).await;
            }
            return;
        }
        if state.conversation(&session).unrestored {
            state.conversation(&session).checking = false;
            if !self.restored(state, &session).await {
                return;
            }
            state.conversation(&session).recovery = Recovery::Checking;
        }
        let turn = match &state.conversation(&session).doing {
            Doing::Starting { .. } => Under::Starts,
            Doing::Running(live) | Doing::Stopping(live) => Under::Way(live.clone()),
            Doing::Idle | Doing::Files => Under::None,
        };
        let turn = match turn {
            Under::None if self.started_by_one_starting(state, &session).await => Under::Starts,
            turn => turn,
        };
        let asked = state.conversation(&session).asked_in_vain.saturating_add(1);
        let service = self.clone();
        tokio::spawn(async move {
            let Some(commands) = service.commands.upgrade() else {
                return;
            };
            let settled = service.reconcile_steers(&session, &turn, asked).await;
            let _ = commands.send(Command::Reconciled { session, settled }).await;
        });
    }

    async fn start_seen(&self, session: &str, input: &Input) -> io::Result<bool> {
        if let Some(start) = input.starts.as_ref().filter(|start| start.carrier.is_some()) {
            return self.store.carrier_confirmed(session, start).await;
        }
        let id = input.id.as_str();
        if self.store.start_proven(session, id).await? {
            return Ok(true);
        }
        // The user row was staged before the adapter was invoked. Only a
        // response from that turn can settle a start after an interrupted handoff.
        Ok(self.store.turn_messages(session, format!("msg_{id}_")).await?
            .iter().any(|row| row["type"] == "assistant" && row["content"].as_array().is_some_and(|parts| {
                parts.iter().any(|part| part["type"] == "tool"
                    || matches!(part["type"].as_str(), Some("text" | "reasoning"))
                        && part["text"].as_str().is_some_and(|text| !text.is_empty()))
            })))
    }

    /// The rows a start that was cut short left of the message `id`, and of its turn.
    async fn staged(&self, session: &str, id: &str) -> io::Result<Vec<String>> {
        let rows = self.store.turn_messages(session, format!("msg_{id}_")).await?;
        let mut ids = vec![id.to_owned()];
        ids.extend(rows.iter().filter_map(|row| row["id"].as_str().map(str::to_owned)));
        Ok(ids)
    }

    /// What the agent itself says of a message that was going to it as Kuvo ended, under any of
    /// the IDs it went with.
    async fn agent_has(&self, session: &str, start: &Start) -> Has {
        let asked = async {
            // (A process that nobody took up can still be at it.)
            if self.holds_turn_of(session).await? {
                return Ok(Has::Unknown);
            }
            if start.handed.is_empty() {
                return Ok(Has::No);
            }
            if let Some(native) = &start.thread
                && self.store.native_thread(session, &start.agent).await?.as_ref() != Some(native)
            {
                // A new thread cannot speak for the one the write went to.
                return Ok(Has::Replaced);
            }
            let thread = self.thread(session, &start.agent).await?;
            let mut has = Has::No;
            for id in &start.handed {
                match thread.has_message(id).await? {
                    Some(true) => return Ok(Has::Yes),
                    Some(false) => {}
                    None if thread.says_what_it_has() => has = Has::Unknown,
                    None => has = Has::NeverSays,
                }
            }
            io::Result::Ok(has)
        };
        asked.await.unwrap_or_else(|error| {
            eprintln!("Kuvo could not ask whether the message reached its agent in {session}: {error}");
            Has::Unknown
        })
    }

    /// Whether an agent's process that still runs has a turn of `session` under way.
    async fn holds_turn_of(&self, session: &str) -> io::Result<bool> {
        let home = kuvo_store::home::Home::new(self.settings.home.clone())?;
        for record in crate::hold::Directory::for_home(&home).retention_records().await? {
            if record.turns()?.values().any(|turn| turn.session == session) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether nothing is left of a start in `session` with no turn under way, or it's back in
    /// the line now: it couldn't be read as this resident began. Nothing else starts there
    /// before, or that message would be lost.
    async fn restored(&self, state: &mut State, session: &str) -> bool {
        if !state.conversation(session).unrestored && !self.store.start_left(session).await {
            return true;
        }
        if self.store.line_after_restart(session).await.is_err() {
            state.conversation(session).unrestored = true;
            self.check_steers_soon(state, session);
            return false;
        }
        state.conversation(session).unrestored = false;
        state.conversation(session).recovery_wait = None;
        self.store.repair_when_needed([session.to_owned()]);
        true
    }

    /// Whether `session` is a subagent whose own turn may yet be taken up, with that of the
    /// conversation that started it.
    async fn started_by_one_starting(&self, state: &State, session: &str) -> bool {
        let mut session = session.to_owned();
        while let Ok(Some(header)) = self.store.read(&session).await {
            let Some(parent) = header.parent() else { return false };
            if state.conversations.get(parent).is_some_and(|parent| matches!(parent.doing, Doing::Starting { .. })) {
                return true;
            }
            session = parent.to_owned();
        }
        false
    }

    /// The attempt before took messages it may not have read, and its process is gone: settled before
    /// the next begins, which is told those it missed.
    pub(super) async fn settle_between(&self, session: &str) {
        let asks = self.store.line(session).await.ok().flatten().is_some_and(|line| {
            line.iter().any(|input| input.steer_receipt.as_ref().is_some_and(SavedReceipt::asks_if_read))
        });
        if asks {
            let settled = self.reconcile_steers(session, &Under::Between, 0).await;
            if let Some(commands) = self.commands.upgrade() {
                let _ = commands.send(Command::Reconciled { session: session.to_owned(), settled }).await;
            }
        }
    }

    /// Settle uncertain handoffs from the agent's own conversation, and send none again that it
    /// may have. (Kuvo's own word does go again, once, where the agent can never say and nothing
    /// of it is there: nobody else would send it.)
    /// `turn`: the one there is as this was asked, which settles what it took itself. `asked`: how
    /// often in a row, this time too, with no turn under way.
    async fn reconcile_steers(&self, session: &str, turn: &Under, asked: u8) -> Settled {
        let goes_on = || match turn {
            Under::None | Under::Between => false,
            Under::Starts => true,
            Under::Way(live) => live.turn.goes_on(live.turn.control().replay_from),
        };
        // (One taken as its turn ended is settled as this is heard: `settle_taken`.)
        let with_turn = |input: &Input| input.steer_receipt.as_ref().is_some_and(|receipt| receipt.taken && receipt.under_way);
        let line = match self.store.line(session).await {
            Ok(Some(line)) => line,
            Ok(None) => return Settled::default(),
            Err(error) => {
                eprintln!("Kuvo could not read what waits in {session}: {error}");
                return Settled { remaining: true, ..Settled::default() };
            }
        };
        if line.iter().any(|input| input.steer_receipt.is_some())
            && self.store.read(session).await.is_ok_and(|header| header.is_some_and(|header| header.parent().is_some()))
        {
            let left = Some(line.iter().map(|input| input.id.clone()).collect());
            let remaining = matches!(turn, Under::Starts) || self.settle_child_line(session, line).await;
            return Settled { remaining, left, ..Settled::default() };
        }
        let (mut retry, mut again) = (false, Vec::new());
        // Stop may have been committed just before the resident disappeared,
        // before a native receipt was saved. Such an answer was never handed
        // over, and no later turn or restart should send it.
        for input in line.iter().filter(|input| stopped_answer(input)
            && input.steer_receipt.is_none() && input.start_state.is_none()) {
            let id = input.id.clone();
            match self.store.edit_line(session, move |line| {
                let removed = line.find(&id).is_some_and(|waiting| stopped_answer(waiting)
                    && waiting.steer_receipt.is_none() && waiting.start_state.is_none());
                if removed { line.take(&id); }
                (removed, removed)
            }).await {
                Ok(Some(true)) => {
                    retry = true; // re-evaluate the remaining ordinary line
                    let _ = self.events.send(InboxEvent::Cancelled { session: session.to_owned(), id: input.id.clone() });
                }
                Err(error) => eprintln!("Kuvo could not cancel the stopped answer in {session}: {error}"),
                _ => {}
            }
        }
        // With no turn under way, how often each that nobody has settled is looked at, before it
        // waits for the person: once where nobody can ever say.
        let mut tries = BTreeMap::new();
        let mut declined = BTreeSet::new();
        for input in line
            .into_iter()
            .filter(|input| input.steer_receipt.is_some() || input.start_state == Some(StartState::Handing))
        {
            if input.start_state == Some(StartState::Handing) {
                if declined.contains(input.handoff_turn()) {
                    continue;
                }
                let seen = self.start_seen(session, &input).await;
                let mut began = matches!(seen, Ok(true)) || input.starts.as_ref().is_some_and(|start| start.heard);
                // (Its start was cut short by a restart, and no turn of it goes on here.)
                if !began && let (Some(start), Under::None) = (&input.starts, turn) {
                    let has = self.agent_has(session, start).await;
                    let once = has == Has::NeverSays && matches!(seen, Ok(false)) && input.is_kuvos_own() && !input.sent_again;
                    match has {
                        Has::Yes => began = true,
                        Has::No if start.if_absent == IfAbsent::Carry || start.carrier.is_some() => {
                            declined.insert(input.handoff_turn().to_owned());
                            let (id, saved) = (input.id.clone(), start.clone());
                            if let Err(error) = self.store.edit_line(session, move |line| {
                                ((), line.declined_start(&id, &saved))
                            }).await {
                                eprintln!("Kuvo could not keep the declined request in {session}: {error}");
                            }
                        }
                        _ if start.if_absent == IfAbsent::Retry && (once || has == Has::No) => {
                            again.push(Again { id: input.id.clone(), start: start.clone(), once });
                        }
                        Has::No => _ = tries.insert(input.id.clone(), LATE_CHECKS),
                        Has::Unknown => _ = tries.insert(input.id.clone(), UNASKED_CHECKS),
                        Has::NeverSays | Has::Replaced if seen.is_ok() => _ = tries.insert(input.id.clone(), 1),
                        _ => {}
                    }
                } else if !began && input.starts.is_none() && seen.is_ok() {
                    tries.insert(input.id.clone(), 1);
                }
                if began {
                    if let (Some(start), Under::None) = (&input.starts, turn)
                        && let Err(error) = self.store.confirm_start(session, &start.agent, input.handoff_turn()).await
                    {
                        eprintln!("Kuvo could not record what reached the agent in {session}: {error}");
                        continue;
                    }
                    let _ = self.leave_line(session, &input.id, input.row(), Left::Began).await;
                }
                continue;
            }
            let Some(mut saved) = input.steer_receipt.clone() else {
                continue;
            };
            if saved.receipt.holder.is_none() && input.id.starts_with("msg_ask_") {
                saved.receipt.holder = input
                    .other
                    .get("askAnswerHolder")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if with_turn(&input) {
                continue;
            }
            let recorded = match self.store.has_message(session, &input.id).await {
                Ok(recorded) => recorded,
                Err(error) => {
                    eprintln!("Kuvo could not check the uncertain message in {session}: {error}");
                    continue;
                }
            };
            let mut looks = 1;
            let delivered = if saved.missed {
                Some(false)
            } else if recorded {
                Some(true)
            } else if saved.receipt.thread.is_empty() {
                None
            } else {
                let answer = match self.thread(session, &saved.provider).await {
                    Ok(thread) => thread.resolve_steer(saved.receipt.clone().into()).await,
                    Err(error) => Err(error),
                };
                looks = if answer.is_ok() { LATE_CHECKS } else { UNASKED_CHECKS };
                answer.ok().flatten()
            };
            // Positive-only receipts cannot establish a refusal, hence can never
            // automatically release a message for another attempt.
            let conclusive = saved.missed || !saved.unconfirmed || !saved.receipt.turn.is_empty();
            let Some(delivered) = delivered.filter(|taken| *taken || conclusive) else {
                // (Its agent took it, and can't say whether it read it: that's the person's to settle.)
                // (So is any other once its agent was asked long enough.)
                if (saved.asks_if_read() || matches!(turn, Under::None) && asked >= looks && !saved.unconfirmed && !saved.under_way)
                    && let Err(error) = self.leave_to_person(session, &input.id).await
                {
                    eprintln!("Kuvo could not keep the unconfirmed message in {session}: {error}");
                    continue;
                }
                if !saved.under_way {
                    tries.insert(input.id, looks);
                }
                continue;
            };
            if delivered && !recorded && goes_on() && self.mark_taken(session, &input.id, false, true).await && goes_on() {
                continue;
            }
            // Its agent took it and its turn ended before it was read: it stands in the conversation,
            // and the next turn is told it. (With a turn going on, it goes to that one instead.)
            if !delivered && (recorded || saved.asks_if_read() && !goes_on()) {
                if let Err(error) = self.finish_delivery(session, &input, Left::Refused, recorded).await {
                    eprintln!("Kuvo could not keep the missed message in {session}: {error}");
                }
                continue;
            }
            if delivered {
                if let Err(error) = self.finish_delivery(session, &input, Left::Accepted(saved.provider), recorded).await {
                    eprintln!("Kuvo could not keep the settled message in {session}: {error}");
                }
                continue;
            }
            // COMPAT(2027-03-11): An older version put a row in before the agent took the message.
            // Goes when all supported upgrades and rollbacks come from one that doesn't.
            let _ = self.store.remove_messages(session, vec![input.id.clone()]).await;
            let id = input.id.clone();
            let observed = input.steer_receipt.clone();
            let source = input.other.get("askAnswerHolder").cloned();
            let changed = self
                .store
                .edit_line(session, move |line| {
                    let Some(waiting) = line.find_mut(&id) else {
                        return (None, false);
                    };
                    // A second controller may already have started another
                    // attempt. A refusal proves only the receipt we checked.
                    if waiting.steer_receipt != observed
                        || waiting.other.get("askAnswerHolder") != source.as_ref()
                    {
                        return (None, false);
                    }
                    if stopped_answer(waiting) {
                        line.take(&id);
                        return (Some(true), true);
                    }
                    waiting.steer_receipt = None;
                    (Some(false), true)
                })
                .await;
            match changed {
                Ok(Some(Some(true))) => {
                    let _ = self.events.send(InboxEvent::Cancelled { session: session.to_owned(), id: input.id });
                }
                Ok(Some(Some(false))) => retry = true,
                Err(error) => eprintln!("Kuvo could not keep the message's retry in {session}: {error}"),
                _ => {}
            }
        }
        match self.store.line(session).await {
            Ok(line) => {
                let remaining: BTreeSet<_> = line.iter().flatten().filter(|input| !with_turn(input)
                    && !again.iter().any(|again| again.id == input.id)
                    && (input.steer_receipt.is_some() || input.begins_unanswered() || stopped_answer(input)))
                    .map(|input| input.id.clone()).collect();
                if !matches!(turn, Under::None) {
                    return Settled { retry, again, remaining: !remaining.is_empty(), ..Settled::default() };
                }
                // (A process that nobody took up can still be at it.)
                if !tries.is_empty() && !matches!(self.holds_turn_of(session).await, Ok(false)) {
                    tries.clear();
                }
                Settled {
                    retry,
                    again,
                    remaining: remaining.iter().any(|id| !tries.contains_key(id)),
                    tries: remaining.iter().filter_map(|id| tries.get(id).copied()).max(),
                    left: Some(remaining),
                }
            }
            Err(error) => {
                eprintln!("Kuvo could not read what waits in {session}: {error}");
                Settled { retry, again, remaining: true, ..Settled::default() }
            }
        }
    }

    async fn leave_to_person(&self, session: &str, id: &str) -> io::Result<()> {
        let id = id.to_owned();
        self.store.edit_line(session, move |line| {
            let receipt = line.find_mut(&id).and_then(|input| input.steer_receipt.as_mut())
                .filter(|receipt| !receipt.under_way);
            let found = receipt.is_some();
            if let Some(receipt) = receipt {
                (receipt.taken, receipt.unconfirmed) = (false, true);
            }
            ((), found)
        }).await.map(drop)
    }

    /// Kuvo's own message that's next, where only ones left to the person wait before it.
    async fn behind_the_left(&self, state: &mut State, session: &str) -> Option<String> {
        let conversation = state.conversation(session);
        // (`asked`: the box is still to say whether the line goes on.)
        if !matches!(conversation.doing, Doing::Idle) || conversation.left_to_person.is_empty() || conversation.asked.is_some() {
            return None;
        }
        let (line, held, in_turn) = self.store.admitted_line(session).await.ok().flatten()?;
        // (What only goes with another message, or at its time, starts nothing.)
        let next = line.into_iter().find(|input| !conversation.left_to_person.contains(&input.id) && !input.is_routine())?;
        (!in_turn && next.is_kuvos_own() && next.steer_receipt.is_none() && next.start_state.is_none() && next.starts.is_none()
            && !next.edit_hold && !held.contains(&next.id) && !conversation.handing.contains_key(&next.id)).then_some(next.id)
    }

    /// A start that was cut short is to begin again. Not where it was begun again while its agent
    /// was asked (the person sent it): that start has its own end, and can be under the same ID.
    async fn start_again(&self, state: &mut State, session: &str, Again { id, start, once }: Again) -> io::Result<bool> {
        if state.conversation(session).doing.turn() == Some(id.as_str()) {
            return Ok(false);
        }
        self.store.edit_line(session, move |line| {
            let Some(waiting) = line.find_mut(&id).filter(|waiting| waiting.begins_unanswered() && waiting.starts.as_ref() == Some(&start)) else {
                return (false, false);
            };
            waiting.start_state = waiting.begins_from_line().then_some(StartState::Preparing);
            waiting.starts = Some(Start::default());
            waiting.sent_again |= once;
            waiting.keep_for_next();
            (true, true)
        }).await.map(|goes| goes == Some(true))
    }

    pub(super) async fn reconciled(
        &self,
        state: &mut State,
        session: &str,
        Settled { mut retry, again, mut remaining, tries, left }: Settled,
    ) {
        let conversation = state.conversation(session);
        conversation.checking = false;
        if let Some(left) = left {
            if conversation.left_to_person != left {
                conversation.asked_in_vain = 0;
            }
            conversation.left_to_person = left;
            if let Some(tries) = tries {
                conversation.asked_in_vain = conversation.asked_in_vain.saturating_add(1);
                remaining |= conversation.asked_in_vain < tries;
            }
        }
        if conversation.retired {
            return;
        }
        // (It goes to the turn under way at its next step.)
        conversation.step_waiting |= retry && matches!(conversation.doing, Doing::Running(_));
        for again in again {
            match self.start_again(state, session, again).await {
                Ok(goes) => retry |= goes,
                Err(error) => {
                    eprintln!("Kuvo could not keep the message's retry in {session}: {error}");
                    remaining = true;
                }
            }
        }
        if !self.started_by_one_starting(state, session).await {
            Box::pin(self.settle_taken(state, session)).await;
        }
        if remaining {
            self.check_steers_soon(state, session);
        }
        // What was to start waited for this. (One that goes again is ahead of it.)
        let behind = state.conversation(session).behind_asked.take();
        if let Some(ended) = behind.filter(|_| !retry) {
            Box::pin(self.advance(state, session, ended)).await;
            let conversation = state.conversation(session);
            if !matches!(conversation.doing, Doing::Idle) || conversation.behind_asked.is_some() {
                return;
            }
        }
        // Even a definite refusal can be about a message from weeks ago.
        // Decide what may go on before retrying it or taking its successor.
        if state.conversation(session).recovery == Recovery::Checking && !(retry && behind.is_some()) {
            if !remaining {
                Box::pin(self.after_restart(state, session)).await;
                let conversation = state.conversation(session);
                if conversation.left_to_person.is_empty() || conversation.recovery != Recovery::None
                    || !matches!(conversation.doing, Doing::Idle)
                {
                    return;
                }
            }
            if retry {
                return;
            }
        }
        if retry && let Ok(Some(line)) = self.store.line(session).await
            && let Some(input) = line.iter().find(|input| {
                input.send_now && input.steer_receipt.is_none() && input.start_state != Some(StartState::Handing)
                    && !state.conversation(session).handing.contains_key(&input.id)
            })
        {
            let into = input.id.starts_with("msg_ask_");
            let _ = self
                .set_delivery(
                    state,
                    session,
                    &input.id,
                    Delivery::Steer,
                    into,
                    true,
                    false,
                )
                .await;
            return;
        }
        // (One whose start was cut short goes on, however the turn before it ended.)
        if retry && let Ok(Some(line)) = self.store.line(session).await
            && line.iter().any(|input| input.starts.is_some() && input.held && !input.begins_unanswered())
        {
            return self.wake(state, session).await;
        }
        // Kuvo's own word that came while its agent was asked about the ones before it: those wait for
        // the person now, and it doesn't wait behind them.
        if !retry && !state.conversation(session).go
            && let Some(id) = self.behind_the_left(state, session).await
        {
            let _ = Box::pin(self.set_delivery(state, session, &id, Delivery::Steer, true, false, false)).await;
            return;
        }
        self.arm_idle(state, session);
        let succeeded = self.last_succeeded(session).await;
        let conversation = state.conversation(session);
        if matches!(conversation.doing, Doing::Idle)
            && (retry || conversation.go)
        {
            let ended = retry.then_some(succeeded);
            Box::pin(self.advance(state, session, ended)).await;
        }
    }

    async fn last_succeeded(&self, session: &str) -> bool {
        self.store.last_succeeded(session).await.unwrap_or(false)
    }

    /// Validate and select in the same actor turn. A stale command action
    /// never becomes a request to interrupt the conversation.
    async fn stop_and_send(&self, state: &mut State, session: &str, id: &str, offer: &str) -> io::Result<Vec<String>> {
        let Some((turn, commands)) = offer.split_once(':') else { return Ok(vec![]) };
        if state.closing { return Ok(vec![]) }
        let conversation = state.conversation(session);
        if conversation.retired || !matches!(conversation.doing, Doing::Idle) {
            return Ok(vec![]);
        }
        let Some((wait, _)) = before_turn(&self.agents, &self.store, session).await else { return Ok(vec![]) };
        if wait.turn != turn {
            return Ok(vec![]);
        }
        let stop: Vec<_> = wait.commands.into_iter().filter(|id| commands.split(',').any(|shown| shown == id)).collect();
        if stop.is_empty() {
            return Ok(vec![]);
        }
        // Only the named commands may be stopped. Across a handover keep
        // the selection in line order, with no permission to stop a turn.
        let wanted = id.to_owned();
        let selected = self.store.edit_line(session, move |line| {
            let Some(input) = line.find_mut(&wanted) else { return (None, false) };
            if input.edit_hold || input.start_state.is_some() || input.steer_receipt.is_some() || stopped_answer(input) {
                return (None, false);
            }
            let changed = input.keep_for_next() || input.send_now;
            input.send_now = false;
            (Some(changed), changed)
        }).await?;
        let Some(changed) = selected.flatten() else { return Ok(vec![]) };
        if changed {
            let _ = self.events.send(InboxEvent::DeliveryChanged {
                session: session.to_owned(), id: id.to_owned(), delivery: Delivery::Steer,
            });
        }
        self.wake(state, session).await;
        Ok(stop)
    }

    async fn save_delivery(
        &self, session: &str, id: &str, delivery: Delivery, now: bool, retry: bool,
    ) -> io::Result<Input> {
        let wanted = id.to_owned();
        let changed = self
            .store
            .edit_line(session, move |line| {
                let Some(at) = line.inputs.iter().position(|input| input.id == wanted) else {
                    return (Err(ErrorKind::NotFound), false);
                };
                let input = &mut line.inputs[at];
                if stopped_answer(input) {
                    return (Err(ErrorKind::NotFound), false);
                }
                if input.start_state == Some(StartState::Handing) {
                    if retry {
                        input.start_state = Some(StartState::Preparing);
                    } else {
                        // (Held back while nobody knows whether its agent has it: it doesn't go
                        // again by itself any more, only when the person sends it.)
                        let held = delivery == Delivery::Queue && input.starts.take().is_some();
                        return (Err(ErrorKind::InvalidInput), held);
                    }
                }
                if input.steer_receipt.is_some() {
                    if retry && input.steer_receipt.as_ref().is_some_and(SavedReceipt::left_unconfirmed) {
                        input.steer_receipt = None;
                    } else {
                        return (Err(ErrorKind::InvalidInput), false);
                    }
                }
                let changed = input.delivery != delivery || now || input.send_now && delivery == Delivery::Queue;
                input.delivery = delivery;
                if now {
                    input.send_now = true;
                } else if delivery == Delivery::Queue {
                    input.send_now = false;
                }
                // (Ahead of all but those sent now before it: they go in the order they came. What
                // the person sends now stops the turn, so it's ahead of other agents' too.)
                let yours = retry || persons(input);
                let first = line.inputs.iter()
                    .take_while(|input| input.send_now && input.id != wanted && (!yours || persons(input))).count();
                if now && at > first {
                    let input = line.inputs.remove(at);
                    line.inputs.insert(first, input.clone());
                    (Ok((changed, input)), true)
                } else {
                    (Ok((changed, line.inputs[at].clone())), changed)
                }
            })
            .await?
            .ok_or_else(|| missing(session))?;
        let (changed, input) = changed.map_err(|kind| match kind {
            ErrorKind::NotFound => io::Error::new(kind, "That message was sent already."),
            _ => io::Error::new(kind, "The agent may have that message already."),
        })?;
        if changed {
            let _ = self.events.send(InboxEvent::DeliveryChanged {
                session: session.to_owned(),
                id: id.to_owned(),
                delivery,
            });
        }
        Ok(input)
    }

    async fn set_delivery(
        &self,
        state: &mut State,
        session: &str,
        id: &str,
        delivery: Delivery,
        into: bool,
        now: bool,
        retry: bool,
    ) -> io::Result<()> {
        if matches!(&state.conversation(session).doing, Doing::Starting { id: starting, .. } if starting == id)
        {
            // A repeated Send Now is the same saved intent, not a new send.
            if now && retry { return Ok(()); }
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "That message was sent already.",
            ));
        }
        if self.store.line(session).await?.is_some_and(|line| {
            line.iter().any(|input| input.id == id && input.edit_hold)
        }) {
            // Open for editing: it stays where it waits until saved or let go.
            return Ok(());
        }
        if into
            && delivery == Delivery::Steer
            && state.conversation(session).handing.contains_key(id)
        {
            if now {
                let wanted = id.to_owned();
                self.store.edit_line(session, move |line| {
                    match line.find_mut(&wanted) {
                        Some(input) if stopped_answer(input) => (Err(missing(&wanted)), false),
                        Some(input) => {input.send_now = true; (Ok(()), true)}
                        None => (Err(missing(&wanted)), false),
                    }
                }).await?.ok_or_else(|| missing(session))??;
            }
            return Ok(());
        }
        if delivery == Delivery::Steer {
            let input = self.store.line(session).await?.and_then(|line| line.into_iter().find(|input| input.id == id));
            let recorded = retry && match input.as_ref() {
                Some(waiting) if waiting.begins_unanswered() => self.start_seen(session, waiting).await?,
                // Its row may be staged before the write. Advance settles it.
                Some(waiting) if waiting.start_state.is_some() || waiting.starts.is_some() => false,
                _ => self.store.has_message(session, id).await?,
            };
            if recorded {
                let _ = self.leave_line(session, id, Value::Null, Left::Began).await?;
                return Ok(());
            }
            if let Some(waiting) = input.as_ref().filter(|input| input.begins_unanswered())
                && matches!(&state.conversation(session).doing, Doing::Running(live) | Doing::Stopping(live)
                    if live.id == waiting.handoff_turn() && !live.turn.is_finishing())
            {
                // The saved input is already going now. Do not send it a
                // second time or report a disk failure for a live handoff.
                return Ok(());
            }
        }
        let input = self.save_delivery(session, id, delivery, now, retry).await?;
        state.conversation(session).left_to_person.remove(id);
        if delivery != Delivery::Steer {
            return Ok(());
        }
        if state.closing {
            return Ok(());
        }
        if input.is_routine() {
            state.conversation(session).routine_stopped = false;
            // The box releasing its queue is not a person's Send Now. A routine
            // input still uses its own deadline (or rides a later prompt).
            if let Some((delay, at)) = next_news(std::iter::once(&input)) {
                self.arm_timer(state, session, at, delay);
            }
            return Ok(());
        }
        let conversation = state.conversation(session);
        if (input.start_state.is_some() || input.starts.is_some()) && !matches!(conversation.doing, Doing::Idle) {
            // A staged user row belongs to its own turn; never steer it into another
            // live turn, whose transcript could then mistake the staging for acceptance.
            conversation.go = true;
            return Ok(());
        }
        // (An answer to what it asks goes into the turn that asked.)
        if now && input.card_answer.is_none() && (retry || persons(&input)) {
            state.conversation(session).now_waits.push(input.id.clone());
            if self.stop_for_now(state, session).await {
                return Ok(());
            }
        }
        let conversation = state.conversation(session);
        if into
            && let Doing::Running(live) = &conversation.doing
            && input.can_steer_now()
            && self.reaches(session, live, &input)
            && live.turn.accepts_steers()
            && self.may_begin(session, &input)
        {
            let live = live.clone();
            self.steer_now(state, session, live, input, SteerMode::CurrentTurn);
        } else if now && (matches!(conversation.doing, Doing::Starting { .. })
            || conversation.doing.live().is_some_and(|live| live.turn.awaiting_start()))
        {
            // Don't hand the next prompt into a native turn that may never
            // have started. It goes at its first safe boundary or after its
            // bounded start failure.
            conversation.step_waiting = true;
            conversation.go = true;
        } else if matches!(conversation.doing, Doing::Stopping(_)) {
            // Steered while its turn stops: it goes once that turn has ended.
            conversation.step_waiting = true;
            conversation.go = true;
        } else {
            conversation.step_waiting = true;
            self.wake(state, session).await;
        }
        Ok(())
    }

    pub(super) async fn cancel(
        &self,
        state: &mut State,
        session: &str,
        id: &str,
        defer: bool,
    ) -> io::Result<Cancelled> {
        if id.starts_with("msg_ask_") {
            return Ok(Cancelled::Busy);
        }
        if matches!(&state.conversation(session).doing, Doing::Starting { id: starting, .. } if starting == id)
        {
            return Ok(Cancelled::Busy);
        }
        // Being handed to the agent: cancelled if it doesn't take it.
        if let Some(handing) = state.conversation(session).handing.get(id) {
            if defer {
                handing.cancelled.store(true, Ordering::SeqCst);
            }
            return Ok(Cancelled::Busy);
        }
        // One whose start was cut short, with no turn of it here any more: the person's to take
        // out, with the row it left.
        let start = self.store.line(session).await?.unwrap_or_default().into_iter().find(|input| {
            input.id == id && (input.starts.is_some() || input.begins_unanswered())
        });
        let cut = start.is_some();
        if let Some(start) = start {
            if state.conversation(session).doing.turn() == Some(start.handoff_turn()) {
                return Ok(Cancelled::Busy);
            }
            if self.start_seen(session, &start).await? {
                return Ok(Cancelled::Missing);
            }
            self.store.remove_messages(session, self.staged(session, id).await?).await?;
        }
        let wanted = id.to_owned();
        let outcome = self
            .store
            .edit_line(session, move |line| match line.find(&wanted) {
                None => (Cancelled::Missing, false),
                Some(input)
                    if input.id.starts_with("msg_ask_")
                        // (One nobody can settle any more is the person's to take out.)
                        || input.steer_receipt.as_ref().is_some_and(|receipt| !receipt.left_unconfirmed())
                        || input.start_state.is_some() && !cut =>
                {
                    (Cancelled::Busy, false)
                }
                Some(_) => {
                    line.take(&wanted);
                    (Cancelled::Removed, true)
                }
            })
            .await?
            .unwrap_or(Cancelled::Missing);
        if outcome == Cancelled::Removed {
            self.relay_held(state, session, id, true).await;
            let _ = self.events.send(InboxEvent::Cancelled {
                session: session.to_owned(),
                id: id.to_owned(),
            });
        }
        Ok(outcome)
    }

    /// A waiting message changed in its place. Never while it's being handed to the agent, and
    /// only from the revision the edit was made for: one delivered meanwhile is missing.
    async fn edit(
        &self,
        state: &mut State,
        session: &str,
        id: &str,
        edit: LineEdit,
    ) -> io::Result<Edited> {
        let conversation = state.conversation(session);
        if matches!(&conversation.doing, Doing::Starting { id: starting, .. } if starting == id)
            || conversation.handing.contains_key(id)
        {
            return Ok(Edited::Busy);
        }
        let wanted = id.to_owned();
        let outcome = self
            .store
            .edit_line(session, move |line| match line.find_mut(&wanted) {
                Some(input)
                    if input.id.starts_with("msg_ask_")
                        || input.synthetic.is_some()
                        || input.is_compaction() =>
                {
                    (Edited::Missing, false)
                }
                None => (Edited::Missing, false),
                Some(input) if input.steer_receipt.is_some() || input.start_state.is_some() => (Edited::Busy, false),
                Some(input) if input.revision != edit.revision => {
                    (Edited::Stale(input.revision), false)
                }
                Some(input) => {
                    input.text = edit.text;
                    input.files = edit.files;
                    input.metadata = edit.metadata;
                    input.edit_hold = false;
                    input.edit_lease = 0;
                    input.revision += 1;
                    (Edited::Changed(input.revision), true)
                }
            })
            .await?
            .unwrap_or(Edited::Missing);
        if let Edited::Changed(revision) = outcome {
            let _ = self.events.send(InboxEvent::Edited {
                session: session.to_owned(),
                id: id.to_owned(),
                revision,
            });
            if matches!(state.conversation(session).doing, Doing::Idle) {
                let ended = self.last_succeeded(session).await;
                Box::pin(self.advance(state, session, Some(ended))).await;
            }
        }
        Ok(outcome)
    }

    /// Open a waiting message for editing (`queue.edit`), holding it on a lease renewed by the
    /// editor; or let it go again (Esc), when the original goes on as queued.
    async fn edit_hold(
        &self,
        state: &mut State,
        session: &str,
        id: &str,
        hold: bool,
    ) -> io::Result<bool> {
        let wanted = id.to_owned();
        let (held, lease, changed) = self
            .store
            .edit_line(session, move |line| {
                let Some(input) = line.find_mut(&wanted) else {
                    return ((false, None, false), false);
                };
                if hold {
                    if input.steer_receipt.is_some() || input.start_state.is_some() {
                        return ((false, None, false), false);
                    }
                    let until = next_edit_lease(input.edit_lease);
                    let changed = !input.edit_hold || input.edit_lease != until;
                    input.edit_hold = true;
                    input.edit_lease = until;
                    ((true, Some(until), changed), changed)
                } else {
                    let changed = input.edit_hold || input.edit_lease != 0;
                    input.edit_hold = false;
                    input.edit_lease = 0;
                    ((true, None, changed), changed)
                }
            })
            .await?
            .unwrap_or((false, None, false));
        if let Some(until) = lease {
            self.arm_edit_lease(session, id, until);
        }
        if changed && !hold && matches!(state.conversation(session).doing, Doing::Idle) {
            let ended = self.last_succeeded(session).await;
            Box::pin(self.advance(state, session, Some(ended))).await;
        }
        Ok(held)
    }

    /// Keep an open edit's hold going while its editor is still there.
    async fn renew_edit(&self, session: &str, id: &str) -> io::Result<bool> {
        let wanted = id.to_owned();
        let now = kuvo_store::now_ms_u64();
        let (held, lease) = self
            .store
            .edit_line(session, move |line| {
                let Some(input) = line.find_mut(&wanted) else {
                    return ((false, None), false);
                };
                if !input.edit_hold || input.edit_lease <= now {
                    return ((false, None), false);
                }
                let until = next_edit_lease(input.edit_lease);
                input.edit_lease = until;
                ((true, Some(until)), true)
            })
            .await?
            .unwrap_or((false, None));
        if let Some(until) = lease {
            self.arm_edit_lease(session, id, until);
        }
        Ok(held)
    }

    /// The editor for a message stopped renewing its lease: let the original go as Esc would.
    pub(super) async fn edit_lease_due(
        &self,
        state: &mut State,
        session: &str,
        id: &str,
        until: u64,
    ) -> io::Result<()> {
        let wanted = id.to_owned();
        let released = self
            .store
            .edit_line(session, move |line| {
                let Some(input) = line.find_mut(&wanted) else {
                    return (false, false);
                };
                if !input.edit_hold || input.edit_lease != until {
                    return (false, false);
                }
                input.edit_hold = false;
                input.edit_lease = 0;
                (true, true)
            })
            .await?
            .unwrap_or(false);
        if released && matches!(state.conversation(session).doing, Doing::Idle) {
            let ended = self.last_succeeded(session).await;
            Box::pin(self.advance(state, session, Some(ended))).await;
        }
        Ok(())
    }

    fn arm_edit_lease(&self, session: &str, id: &str, until: u64) {
        let commands = self.commands.clone();
        let (session, id) = (session.to_owned(), id.to_owned());
        let delay = Duration::from_millis(until.saturating_sub(kuvo_store::now_ms_u64()).max(1));
        let deadline = tokio::time::Instant::now() + delay;
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(commands) = commands.upgrade() {
                let _ = commands
                    .send(Command::EditLeaseDue { session, id, until })
                    .await;
            }
        });
    }

    async fn confirm(&self, session: &str, id: &str) -> io::Result<bool> {
        let wanted = id.to_owned();
        let waiting = self
            .store
            .edit_line(session, move |line| {
                let waiting = line.inputs.iter().any(|input| input.acknowledges(&wanted));
                // Written again (synced) before the box lets go of its copy.
                (waiting, waiting)
            })
            .await?
            .ok_or_else(|| missing(session))?;
        Ok(waiting || self.store.has_message(session, id).await?)
    }

    async fn cancel_handoff(&self, session: &str, id: String, token: String) -> io::Result<bool> {
        if self.store.has_message(session, &id).await? {
            return Ok(false);
        }
        self.store
            .edit_line(session, move |line| {
                if line.find(&id).is_some() {
                    return (false, false);
                }
                line.cancelled_handoffs.insert(token, Value::String(id));
                (true, true)
            })
            .await?
            .ok_or_else(|| missing(session))
    }

    pub(super) async fn started_delivery(&self, state: &mut State, session: &str) {
        if state.closing {
            return;
        }
        let conversation = state.conversation(session);
        let seen = std::mem::take(&mut conversation.step_seen_while_starting);
        if !conversation.step_waiting && conversation.now_waits.is_empty() {
            return;
        }
        let Doing::Running(live) = &conversation.doing else {
            return;
        };
        let live = live.clone();
        if !live.turn.accepts_steers() {
            return;
        }
        if self.now_waits(state, session).await && self.stop_for_now(state, session).await {
            return;
        }
        if live.turn.control().thread.takes_steers() || self.store.person_waits().holds(session) {
            self.steer_waiting(state, session, live).await;
        } else if seen {
            self.step_boundary(state, session, &live.id).await;
        }
    }
    async fn steer_waiting(&self, state: &mut State, session: &str, live: Live) {
        state.conversation(session).step_waiting = false;
        if let Ok(Some((line, held, _))) = self.store.admitted_line(session).await {
            for input in line.into_iter().filter(|input| {
                !held.contains(&input.id) && input.can_steer_now()
                    && input.delivery == Delivery::Steer
                    && !input.held
                    && !input.edit_hold
                    && input.steer_receipt.is_none()
                    && input.start_state.is_none()
                    && (!input.is_routine() || input.is_background_result())
            }) {
                if !self.reaches(session, &live, &input) || !self.may_begin(session, &input) {
                    state.conversation(session).step_waiting = true;
                } else if !state.conversation(session).handing.contains_key(&input.id) {
                    self.steer_now(state, session, live.clone(), input, SteerMode::CurrentTurn);
                }
            }
        }
    }

    /// The person's Send Now while a turn runs: their Stop, and the message goes next, in one.
    /// It waits in the line meanwhile, so a restart in between neither loses it nor sends it
    /// twice. False where it goes into the turn as Send does: while that asks the person
    /// something, which stays theirs to answer. (One sent now as the turn is stopped already stops
    /// the one after, once that has its message: each reaches its agent.)
    async fn stop_for_now(&self, state: &mut State, session: &str) -> bool {
        if self.store.background().has_child(session) {
            return false;
        }
        let conversation = state.conversation(session);
        let live = match &conversation.doing {
            Doing::Running(live) if !live.turn.is_finishing() => live.clone(),
            Doing::Starting { .. } => {
                // (Its own message may not have reached its agent yet: that one goes first.)
                (conversation.step_waiting, conversation.go) = (true, true);
                return true;
            }
            _ => return false,
        };
        if live.turn.awaiting_start() {
            (conversation.step_waiting, conversation.go) = (true, true);
            return true;
        }
        if live.turn.control().asks.waits_for_an_answer() {
            if live.turn.control().thread.takes_steers() {
                return false;
            }
            conversation.step_waiting = true;
            return true;
        }
        if let Stopping::Turn(turn) = self.interrupt(state, session, true).await {
            tokio::spawn(async move {
                if let Err(error) = turn.interrupt().await {
                    eprintln!("Kuvo could not stop a turn for the message sent now: {error}");
                }
            });
        }
        true
    }

    /// Whether a message the person sent now still waits to stop the turn (`now_waits`).
    async fn now_waits(&self, state: &mut State, session: &str) -> bool {
        if state.conversation(session).now_waits.is_empty() {
            return false;
        }
        let Ok(Some((line, held, _))) = self.store.admitted_line(session).await else { return false };
        let waits = |id: &String| line.iter().any(|input| input.id == *id && input.send_now && input.delivery == Delivery::Steer
            && !input.edit_hold && input.steer_receipt.is_none() && input.start_state.is_none()
            && !held.contains(id));
        let now_waits = &mut state.conversation(session).now_waits;
        now_waits.retain(waits);
        !now_waits.is_empty()
    }

    /// If a different native attempt can take steers, deliver at its boundary.
    /// Without that protocol support, only the person's Send Now ends a running turn
    /// (`stop_for_now`): any other waiting input starts after the turn's own completion.
    pub(super) async fn step_boundary(&self, state: &mut State, session: &str, turn: &str) {
        if state.closing {
            return;
        }
        let conversation = state.conversation(session);
        if !conversation.step_waiting && conversation.now_waits.is_empty() {
            return;
        }
        if matches!(&conversation.doing, Doing::Starting { id, .. } if id == turn) {
            conversation.step_seen_while_starting = true;
            return;
        }
        let Doing::Running(live) = &conversation.doing else {
            return;
        };
        if live.id != turn || !live.turn.accepts_steers() {
            return;
        }
        let live = live.clone();
        if self.now_waits(state, session).await && self.stop_for_now(state, session).await {
            return;
        }
        if live.turn.control().thread.takes_steers() || self.store.person_waits().holds(session) {
            self.steer_waiting(state, session, live).await;
        }
    }

    async fn discard_own(&self, session: &str, provider: &str) -> bool {
        match self.thread(session, provider).await {
            Ok(thread) => thread.discard_own().await.unwrap_or(false),
            Err(_) => false,
        }
    }

    /// A native completion may have been offered but not yet reached this
    /// actor. Only ask agents that already have this conversation open.
    async fn discard_pending_own(&self, session: &str) -> bool {
        let mut discarded = false;
        for entry in self.agents.roster().all() {
            if entry.agent.open_sessions().await
                .is_ok_and(|open| open.iter().any(|id| id == session))
            {
                discarded |= self.discard_own(session, &entry.account.provider().to_string()).await;
            }
        }
        discarded
    }

    async fn stop_native_child(&self, parent: &str, child: &str, provider: Option<&str>) -> bool {
        let mut stopped = false;
        if let Some(provider) = provider
            && let Ok(thread) = self.thread(parent, provider).await
        {
            match thread.stop_child(child).await {
                Ok(native) => stopped = native,
                Err(error) => eprintln!("Kuvo could not stop the native subagent: {error}"),
            }
        }
        self.store.background().stop_child(child) || stopped
    }

    async fn stop_native_children(&self, session: &str) -> bool {
        let children = self.store.background().children_of(session);
        for child in &children {
            let fields = self
                .store
                .read(child)
                .await
                .ok()
                .flatten()
                .map(|header| header.into_fields())
                .unwrap_or_default();
            self.stop_native_child(
                session,
                child,
                fields
                    .get("model")
                    .and_then(|model| model["providerID"].as_str()),
            )
            .await;
        }
        !children.is_empty()
    }

    pub(super) async fn stop_background(&self, session: &str, commands: bool) -> io::Result<bool> {
        if self.store.read(session).await?.is_none() {
            return Ok(false);
        }
        self.stop_native_children(session).await;
        let background = self.store.background();
        if commands {
            for job in background.running(session, false) {
                background.stop(&job.id).await;
            }
        }
        if background.has_helpers(session) {
            let roster = self.agents.roster();
            for entry in roster.all() {
                if entry
                    .agent
                    .open_sessions()
                    .await
                    .is_ok_and(|open| open.iter().any(|id| id == session))
                    && let Ok(thread) = self
                        .thread(session, &entry.account.provider().to_string())
                        .await
                    && let Err(error) = thread.stop_helpers().await
                {
                    eprintln!("Kuvo could not stop a native background task: {error}");
                }
            }
        }
        Ok(true)
    }

    pub(super) async fn interrupt(
        &self,
        state: &mut State,
        session: &str,
        resume: bool,
    ) -> Stopping {
        let active_child = self.store.background().has_child(session);
        if (active_child || matches!(state.conversation(session).doing, Doing::Idle))
            && let Ok(Some(header)) = self.store.read(session).await
            && let Some(parent) = header.parent().map(str::to_owned)
        {
            let fields = Value::Object(header.into_fields());
            let direct = matches!(
                serde_json::from_value::<crate::subagent::Messages>(
                    fields["metadata"]["kuvo"]["messages"].clone()
                ),
                Ok(crate::subagent::Messages::Direct)
            );
            if active_child || direct {
                // A direct child prompt may have reached its native thread
                // before the child writer is registered as running.
                let stopped = self
                    .stop_native_child(&parent, session, fields["model"]["providerID"].as_str())
                    .await;
                return if active_child || stopped {
                    Stopping::Child
                } else {
                    Stopping::Nothing
                };
            }
        }
        if active_child {
            self.store.background().stop_child(session);
            return Stopping::Child;
        }
        if !resume {
            let conversation = state.conversation(session);
            conversation.decline_own = true;
            conversation.recovery = Recovery::None;
            conversation.now_waits.clear();
            conversation.behind_asked = None;
            conversation.part_waits = None;
            if conversation.asked.take().is_some() {
                self.emit_idle(state, session);
            }
        }
        let mut declined_own = if !resume && let Some(own) = state.conversation(session).own.take() {
            self.discard_own(session, &own.model.provider).await
        } else {
            false
        };
        let parent_ended = {
            let doing = &state.conversation(session).doing;
            matches!(doing, Doing::Idle)
                || doing.live().is_some_and(|live| live.turn.is_finishing())
        };
        if !resume && parent_ended {
            // Discard the native offer even if its asynchronous message has
            // not yet reached us. The decline flag also catches a late offer.
            declined_own |= self.discard_pending_own(session).await;
            if self.stop_native_children(session).await {
                return Stopping::Child;
            }
        }
        // (First: a start that's noted from now on sees it.)
        if let Doing::Starting { stop, .. } = &state.conversation(session).doing {
            stop.cancel();
        }
        if let Some(turn) = state.conversation(session).doing.turn().map(str::to_owned)
            && let Err(error) = self.store.edit_line(session, move |line| ((), line.stop_start(&turn))).await
        {
            eprintln!("Kuvo could not keep that the start in {session} was stopped: {error}");
        }
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("start-stopped");
        let conversation = state.conversation(session);
        match std::mem::take(&mut conversation.doing) {
            Doing::Running(live) | Doing::Stopping(live) => {
                let turn = live.turn.clone();
                turn.supersede(resume);
                conversation.doing = Doing::Stopping(live);
                conversation.go = resume;
                Stopping::Turn(turn)
            }
            Doing::Starting { id, stop, provider } => {
                conversation.doing = Doing::Starting { stop, id, provider };
                conversation.go = resume;
                Stopping::Starting
            }
            Doing::Files => {
                conversation.go |= resume;
                if declined_own {
                    Stopping::Starting
                } else {
                    Stopping::Nothing
                }
            }
            Doing::Idle => {
                if resume {
                    self.wake(state, session).await;
                }
                if declined_own {
                    Stopping::Starting
                } else {
                    Stopping::Nothing
                }
            }
        }
    }

    pub(super) fn arm_routine(&self, state: &mut State, session: &str, at: u64) {
        self.arm_timer(state, session, at, at.saturating_sub(kuvo_store::now_ms_u64()).min(60_000));
    }

    fn arm_timer(&self, state: &mut State, session: &str, at: u64, delay: u64) {
        let conversation = state.conversation(session);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(delay);
        if conversation.routine_timer.as_ref().is_some_and(|timer| timer.deadline <= deadline) { return; }
        let commands = self.commands.clone();
        let session = session.to_owned();
        let timer = tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(commands) = commands.upgrade() {
                let _ = commands.send(Command::RoutineDue { session, at }).await;
            }
        });
        conversation.routine_timer = Some(super::RoutineTimer {
            at, deadline, _task: tokio_util::task::AbortOnDropHandle::new(timer),
        });
    }

    /// Starts the first message you steered, now if nothing runs. (A turn
    /// under way decides at its end.)
    pub(super) async fn wake(&self, state: &mut State, session: &str) {
        let conversation = state.conversation(session);
        if matches!(conversation.doing, Doing::Idle) {
            conversation.go = true;
        } else if conversation.between_turns.upgrade().is_none() {
            return;
        }
        Box::pin(self.advance(state, session, None)).await;
    }

    /// The box's answer to a line that asked before it went on after a turn (`LineGate`): it goes
    /// on as it would have then, or stays idle. False if it doesn't wait for one any more.
    async fn answered(&self, state: &mut State, session: &str, goes: bool) -> bool {
        let conversation = state.conversation(session);
        let Some(asked) = conversation.asked.take() else { return false };
        if !matches!(conversation.doing, Doing::Idle) {
            return false;
        }
        if goes {
            conversation.go |= asked.go;
            conversation.cleared = true;
            Box::pin(self.advance(state, session, asked.ended)).await;
            state.conversation(session).cleared = false;
        }
        self.emit_idle(state, session);
        true
    }

    /// Whether `input` may begin: anything may but a part of a group chat's work that the box is
    /// still to ask about (`PartGate`).
    fn may_begin(&self, session: &str, input: &Input) -> bool {
        let Some(kuvo) = input.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")).filter(|kuvo| kuvo["groupChatPart"].is_object()) else {
            return true;
        };
        self.part_gate.get().is_some_and(|gate| gate(session, kuvo))
    }

    /// A part that couldn't begin may now.
    pub(super) async fn look_again(&self, state: &mut State, session: Option<String>) {
        if state.closing {
            return;
        }
        let Some(session) = session else {
            // (Each in order with what else its conversation does.)
            let waiting: Vec<_> = state.conversations.iter().filter(|(_, conversation)| conversation.part_waits.is_some()).map(|(id, _)| id.clone()).collect();
            state.passed_on.extend(waiting.into_iter().map(|session| Command::LookAgain { session: Some(session) }));
            return;
        };
        let conversation = state.conversation(&session);
        // (After a turn under way the line is looked at anyway.)
        if !matches!(conversation.doing, Doing::Idle) {
            return;
        }
        match conversation.part_waits.take() {
            Some(super::PartWaits::Restart { at }) => Box::pin(self.after_restart_at(state, &session, at)).await,
            Some(super::PartWaits::Turn(asked)) => {
                conversation.go |= asked.go;
                Box::pin(self.advance(state, &session, asked.ended)).await;
            }
            None => {}
        }
    }

    /// What starts next when nothing runs: after a turn that ended on its
    /// own, the next message in line, steered ones first; otherwise the first
    /// you steered, if you asked (`go`). After a Stop or an error, nothing
    /// more starts until you say. `ended`: whether the turn that just ended
    /// went through.
    pub(super) async fn advance(&self, state: &mut State, session: &str, ended: Option<bool>) {
        let Ok(_rental) = self.admit_turn() else { return; };
        let closing = state.closing;
        if state.conversations.get(session).is_some_and(|c| c.recovering.is_some() || c.recovery_failed) {
            return;
        }
        // Check late acceptances before collecting history for the next prompt.
        Box::pin(self.settle_taken(state, session)).await;
        let conversation = state.conversation(session);
        if conversation.retired || closing || conversation.stopped_ahead {
            return;
        }
        // An asynchronous question can outlive the native turn. Only routine
        // news may continue then, through the same checks and batching as idle.
        let parked = match &conversation.doing {
            Doing::Idle => None,
            Doing::Running(live) if conversation.between_turns.upgrade().is_some()
                && conversation.handing.is_empty() && !conversation.decline_own => Some(live.clone()),
            _ => return,
        };
        if parked.is_none() && let Some(own) = conversation.own.take() {
            self.start_own(state, session, own).await;
            if !matches!(state.conversation(session).doing, Doing::Idle) {
                return;
            }
        }
        if parked.is_none() && !self.restored(state, session).await {
            return;
        }
        let (line, held, in_turn) = match self.store.admitted_line(session).await {
            Ok(Some(admitted)) => admitted,
            Ok(None) => return,
            Err(_) => {
                // A wake-up due while the queue can't be read has no timer left: it's looked at
                // again until it can be.
                self.arm_routine(state, session, kuvo_store::now_ms_u64().saturating_add(UNREAD_QUEUE.as_millis() as u64));
                return;
            }
        };
        // What starts next is told what the last turn never read, once its agent has said.
        if parked.is_none() && line.iter().any(|input| input.steer_receipt.as_ref().is_some_and(|saved| saved.taken)) {
            let ended = ended.or(state.conversation(session).behind_asked.flatten());
            state.conversation(session).behind_asked = Some(ended);
            self.check_steers_soon(state, session);
            return;
        }
        if ended.is_some() && line.iter().any(|input| input.begins_unanswered()
            || input.steer_receipt.as_ref().is_some_and(|saved| saved.left_unconfirmed() && !saved.receipt.thread.is_empty()))
        {
            self.check_steers_soon(state, session);
        }
        if line.iter().any(|input| stopped_answer(input) && input.steer_receipt.is_none() && input.start_state.is_none()) {
            self.check_steers_soon(state, session);
            return;
        }
        let conversation = state.conversation(session);
        let waiting = conversation.waiting.take();
        let ended = ended.or_else(|| waiting.as_ref().and_then(|wait| wait.ended));
        let go = conversation.go;
        // (One the box holds isn't started: it waits until it's steered.)
        let handing =
            |id: &str| conversation.handing.contains_key(id) || held.iter().any(|kept| kept == id);
        // The lead's next queued request used to follow the native completion turn.
        // Preserve that report boundary while its result waits for native delivery or
        // for the routine inbox. A person's own input never waits.
        let completion_waiting = self.store.background().completion_pending(session)
            || self.store.background().completion_routed(session)
            || line.iter().any(|input| input.routine_at().is_some()
                && input.metadata.as_ref().is_some_and(|metadata| metadata["kuvo"]["nativeCompletion"] == true));
        let held_letter = |input: &Input| completion_waiting
            && agent_letter(input) && input.start_state.is_none();
        let ready = conversation.routine_ready.max(kuvo_store::now_ms_u64());
        let routine_due = line.iter().enumerate().filter(|(_, input)| !handing(&input.id)
            && !input.edit_hold
            && input.steer_receipt.is_none() && (!in_turn || input.delivery == Delivery::Steer)
            && input.routine_at().is_some_and(|at| at <= ready))
            // A command at its deadline must not wait for a watch's verdict.
            .min_by_key(|(_, input)| !input.is_background_result())
            .map(|(index, _)| index);
        let parts: Vec<_> = line.iter().filter(|input| !self.may_begin(session, input)).map(|input| input.id.clone()).collect();
        let handing = |id: &str| handing(id) || parts.iter().any(|part| part == id);
        // Kept until its word comes, whatever is looked at meanwhile. (How a turn ended since counts.)
        if parked.is_none() && !parts.is_empty() {
            conversation.part_waits = Some(match conversation.part_waits.take() {
                Some(super::PartWaits::Restart { at }) if ended.is_none() => super::PartWaits::Restart { at },
                Some(super::PartWaits::Turn(asked)) if ended.is_none() => super::PartWaits::Turn(super::Asked { ended: asked.ended, go: go || asked.go }),
                _ => super::PartWaits::Turn(super::Asked { ended, go }),
            });
        }
        let index = if parked.is_some() {
            if in_turn || line.iter().any(|input| input.steer_receipt.is_some()
                || input.card_answer.is_some() || input.send_now)
            {
                return;
            }
            routine_due
        } else {
            // (Where the box hands what's queued over in its order, only what's steered goes.)
            next_in_line(&line, ended == Some(true), conversation.go, |id| handing(id)
                || line.iter().any(|input| input.id == id && (input.is_routine() || held_letter(input))))
                .filter(|at| !in_turn || line[*at].delivery == Delivery::Steer)
                .or_else(|| (ended == Some(true) || conversation.go).then_some(routine_due).flatten())
        };
        // (With nothing to start but one being handed, Send Now waits for it.)
        if parked.is_none() && (index.is_some() || conversation.handing.is_empty()) {
            conversation.go = false;
        }
        let Some(index) = index else {
            // (A part has its word already, and nobody could follow it as that came.)
            let has_word = parked.is_none() && parts.is_empty() && conversation.part_waits.is_some();
            let future = line.iter().filter(|input| !handing(&input.id) && input.routine_at().is_some_and(|at| at > ready));
            if let Some((delay, at)) = next_news(future) {
                self.arm_timer(state, session, at, delay);
            } else if line.iter().any(held_letter) {
                // The adapter may still be deciding on the native grace, or may
                // have exited meanwhile. Recheck without letting a letter stall.
                self.arm_routine(state, session, kuvo_store::now_ms_u64().saturating_add(1000));
            }
            if has_word {
                state.passed_on.push_back(Command::LookAgain { session: Some(session.to_owned()) });
            }
            return;
        };
        let mut input = line[index].clone();
        let id = input.id.clone();
        let Ok(sent) = self.store.has_message(session, &id).await else { return };
        if sent {
            let staged = input.start_state == Some(StartState::Preparing) || input.starts.is_some();
            let recorded = if staged {
                match self.start_seen(session, &input).await {
                    Ok(seen) => seen,
                    Err(_) => return,
                }
            } else {
                true
            };
            if recorded {
                // Already taken: retire its saved input without another send.
                let row = input.row();
                if matches!(self.leave_line(session, &id, row, Left::Began).await, Ok(true)) {
                    Box::pin(self.advance(state, session, ended)).await;
                }
                return;
            }
            // Its staged user row (not an adapter receipt) may precede the idle
            // mark from a restarted preparation. Put the retry at the end of
            // the transcript, rather than upserting it on the wrong side of that mark.
            let Ok(ids) = self.staged(session, &id).await else { return };
            if !matches!(self.store.remove_messages(session, ids).await, Ok(true)) {
                return;
            }
        }
        if line[index].card_answer == Some(crate::session::CardAnswer::DismissedWithoutReason) {
            if let Ok(row) = self.record(session, &line[index]).await
                && matches!(self.leave_line(session, &id, row, Left::Began).await, Ok(true))
            {
                Box::pin(self.advance(state, session, ended)).await;
            }
            return;
        }
        // It may have joined the line before the person set a usage cap that's reached now: the box
        // looks, away from this actor, and answers (`answered`) or holds it, with the rest in
        // order. Send Now, and one already being started, go on.
        if ended.is_some() && !conversation.cleared
            && !input.is_compaction() && !input.send_now && input.start_state.is_none()
            && self.line_gate.get().is_some_and(|gate| gate(session))
        {
            conversation.asked = Some(super::Asked { ended, go });
            return;
        }
        // Subscribe before checking which agent owns this line. The old
        // thread may never report another change (a server can run for days).
        let mut roster = self.agents.roster_changes();
        roster.borrow_and_update();
        let mut selection = self.store.selections.subscribe();
        let mut accounts = self.agents.feed().account_changes();
        if parked.is_none()
            && let Some((_, mut changes)) = before_turn(&self.agents, &self.store, session).await
        {
            let cancel = tokio_util::sync::CancellationToken::new();
            conversation.go = go;
            conversation.waiting = Some(Waiting { id: input.id.clone(), ended, _cancel: cancel.clone().drop_guard() });
            let commands = self.commands.clone();
            let session = session.to_owned();
            let store = self.store.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        _ = changes.changed() => break,
                        _ = roster.changed() => break,
                        edit = selection.recv() => {
                            if !matches!(edit, Ok(id) if id != session) { break; }
                        }
                        _ = accounts.changed() => break,
                    }
                }
                store.line_changed();
                if let Some(commands) = commands.upgrade() {
                    let _ = commands.send(Command::GoOn { session, idle: true }).await;
                }
            });
            return;
        }
        let routine_selected = input.is_routine();
        if routine_selected && !input.is_background_result() && !input.routine_approved() && !input.routine_deferred() {
            // A watch check can take a minute. Keep the command deadline
            // armed while it runs, even if the watch was due first.
            let waiting = line.iter().filter(|other| other.is_routine()
                && other.steer_receipt.is_none() && !handing(&other.id));
            let command = next_news(waiting.clone().filter(|other| other.is_background_result()
                && other.routine_at().is_some_and(|at| at > ready)));
            if conversation.routine_judging.is_none() {
                let news = waiting.filter(|other| !other.is_background_result()).cloned().collect();
                self.judge_routine(state, session, news);
            }
            if let Some((delay, at)) = command {
                self.arm_timer(state, session, at, delay);
            }
            return;
        }
        if !input.is_compaction() && input.card_answer.is_none() && input.synthetic.is_none() && input.start_state.is_none() {
            // All currently admitted routine news shares the first one's window. News that
            // carries a result already known to the agent instead rides its next prompt.
            // The exact aggregate and its constituent IDs are committed before starting it.
            let ids: Vec<String> = line.iter().filter(|other| other.id != input.id
                && (other.is_background_result() || other.routine_deferred() || input.is_routine() && other.is_routine()
                    || conversation.routine_judging.as_ref().is_some_and(|candidates| candidates.iter().any(|candidate| candidate.matches(other))))
                && other.steer_receipt.is_none() && !handing(&other.id))
                .map(|other| other.id.clone()).collect();
            if !ids.is_empty() {
                let selected = input.id.clone();
                let merge_ids = ids.clone();
                let continuing = parked.is_some();
                let merged = self.store.edit_line(session, move |line| {
                    let Some(mut aggregate) = line.find(&selected).cloned() else { return (None, false) };
                    let mut aliases = aggregate.routine_aliases().map(str::to_owned).collect::<Vec<_>>();
                    let original = (!aggregate.is_routine()).then_some(aggregate.text.len());
                    if original.is_some() {
                        aggregate.text.push_str(ROUTINE_NEWS);
                    }
                    let mut owed = false;
                    for id in &merge_ids {
                        if let Some(other) = line.take(id) {
                            owed |= other.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")).is_some_and(kuvo_store::bot_turns::owed);
                            aggregate.text.push_str("\n\n");
                            aggregate.text.push_str(&other.text);
                            aliases.push(other.id.clone());
                            aliases.extend(other.routine_aliases().map(str::to_owned));
                        }
                    }
                    let metadata = aggregate.metadata.get_or_insert_with(Default::default);
                    let kuvo = metadata.entry("kuvo".to_owned()).or_insert_with(|| serde_json::json!({}));
                    if !kuvo.is_object() {
                        let prior = std::mem::replace(kuvo, serde_json::json!({}));
                        kuvo["routinePriorMetadata"] = prior;
                    }
                    kuvo["routineAliases"] = serde_json::json!(aliases);
                    // (What any of them owes the person, all of them do.)
                    if owed {
                        kuvo["answersYou"] = true.into();
                    }
                    if let Some(original) = original {
                        kuvo["routineOriginalBytes"] = serde_json::json!(original);
                    }
                    // A continuation uses a steer receipt, not startup staging.
                    // Staging would turn routine news into an ordinary user reply.
                    if !continuing {
                        aggregate.keep_for_next();
                        aggregate.start_state = Some(StartState::Preparing);
                    }
                    *line.find_mut(&selected).expect("selected input") = aggregate.clone();
                    (Some(aggregate), true)
                }).await;
                let Ok(Some(Some(aggregate))) = merged else { return };
                input = aggregate;
                if line.iter().all(|other| other.routine_at().is_none() || other.id == input.id || ids.contains(&other.id)) {
                    state.conversation(session).routine_timer = None;
                }
                state.conversation(session).routine_judging = None;
                for id in ids {
                    let _ = self.events.send(InboxEvent::Cancelled { session: session.to_owned(), id });
                }
            }
        }
        if let Some(live) = parked {
            if input.is_routine() {
                self.steer_now(state, session, live, input, SteerMode::ResumeRoutine);
            }
            return;
        }
        // The preparation owns this input, but the saved line is its durable
        // handoff receipt until the writer records its message. An accepted
        // input selected here must also go on after a resident exits before
        // that row is written. Unselected (or explicitly held) inputs stay
        // waiting; compaction is not resumed across a resident exit.
        let keep = !input.is_compaction() && input.keep_for_next();
        let prepare = input.begins_from_line() && input.start_state.is_none();
        if prepare {
            input.start_state = Some(StartState::Preparing);
        }
        let starts = (!input.is_compaction() && input.start_state.is_none()).then(Start::default);
        let marks = input.starts != starts;
        input.starts.clone_from(&starts);
        if keep || prepare || marks {
            let id = input.id.clone();
            match self
                .store
                .edit_line(session, move |line| {
                    let Some(selected) = line.find_mut(&id) else {
                        return (false, false);
                    };
                    let changed = selected.keep_for_next();
                    if prepare {
                        selected.start_state = Some(StartState::Preparing);
                    }
                    selected.starts = starts;
                    (true, changed || prepare || marks)
                })
                .await
            {
                Ok(Some(true)) => {}
                Ok(_) => return,
                Err(error) => {
                    eprintln!("Kuvo could not keep the selected message in {session}: {error}");
                    return;
                }
            }
        }
        if routine_selected {
            state.conversation(session).routine_ready = 0;
        }
        // (Also where it can't start: nothing is tried again for it.)
        state.conversation(session).part_waits = None;
        self.start_from_line(state, session, input).await;
    }

    async fn start_from_line(&self, state: &mut State, session: &str, input: Input) {
        let header = match super::resolve_legacy_header(&self.store, &self.agents, session).await {
            Ok(Some(header)) => header,
            Ok(None) => return,
            Err(error) => {
                eprintln!("Kuvo could not resolve the model for {session}: {error}");
                return;
            }
        };
        let Some(folder) = header.directory().map(PathBuf::from) else {
            return;
        };
        if input.is_compaction() {
            return self
                .start_compaction(state, session, folder, header.into_fields(), input)
                .await;
        }
        let kuvo = input.metadata.as_ref().and_then(|metadata| metadata.get("kuvo"));
        if input.synthetic.is_none() && !kuvo.is_some_and(|kuvo| kuvo.get("note").is_some() || kuvo.get("wake").is_some()) {
            let original = kuvo.and_then(|kuvo| kuvo["routineOriginalBytes"].as_u64());
            self.queue_choice(session, before_routine_news(&input.text, original)).await;
        }
        let note = input.row_details();
        let child = header.parent().is_some();
        let fields = header.into_fields();
        let mut prompt = input.prompt();
        if !child {
            if kuvo_store::bot_note::is_bot(&Value::Object(fields.clone())) {
                self.say_who_reads(&input, &mut prompt);
                self.say_of_job(session, &input, &mut prompt, None).await;
            }
            self.say_of_the_person(&input, &mut prompt);
        }
        self.remind_of_asks(session, &input, &mut prompt);
        let setup = turn_setup(
            &self.settings.home,
            folder,
            &fields,
            &input.id,
            TurnKind::Prompt(prompt),
        );
        let (mut turn, policy) = match setup {
            Ok(setup) => setup,
            Err(error) => {
                eprintln!("Kuvo could not start coding-agent session {session}: {error}");
                kuvo_telemetry::record(kuvo_telemetry::catalog::SystemOperationFailed {
                    operation: Some(kuvo_telemetry::catalog::Operation::AgentStart),
                    code: Some(kuvo_telemetry::classify::code(&error)),
                });
                return;
            }
        };
        self.bot_memory(session, &fields, &mut turn).await;
        turn.instructions = with_yours(&self.settings.home, self.store.instructions(session, &self.settings.home).await.unwrap_or_default());
        // (Said delivered as it leaves the line, once its agent took it and its row is written.)
        let shown = input.prompt_as_sent();
        self.spawn_start(
            state,
            session.to_owned(),
            turn,
            policy,
            note,
            Some(shown),
            0,
        );
    }

    /// The conversation summarized by the agent that holds it. Asked before the
    /// turn that ran ended, it may have moved on: it fails, saying why.
    async fn start_compaction(
        &self,
        state: &mut State,
        session: &str,
        folder: PathBuf,
        mut header: serde_json::Map<String, Value>,
        input: Input,
    ) {
        let actual = self
            .store
            .holding_model(session, header.get("model"))
            .await
            .ok()
            .flatten();
        let why = if let Some(actual) = actual {
            header.insert("model".into(), actual);
            self.why_not_compact(session, &header, false).await
        } else {
            Some("There's nothing to summarize yet.".into())
        };
        let setup = turn_setup(
            &self.settings.home,
            folder,
            &header,
            &input.id,
            TurnKind::Compact {
                automatic: input.is_automatic_compaction(),
            },
        );
        let (mut turn, policy) = match setup {
            Ok(setup) => setup,
            Err(error) => {
                eprintln!("Kuvo could not summarize coding-agent session {session}: {error}");
                return;
            }
        };
        self.bot_memory(session, &header, &mut turn).await;
        turn.instructions = with_yours(&self.settings.home, self.store.instructions(session, &self.settings.home).await.unwrap_or_default());
        if let Some(why) = why {
            let error = io::Error::new(ErrorKind::InvalidInput, why);
            let agent = if turn.plan { "plan" } else { "build" };
            let written = crate::turn_projection::record_failed_start(
                self.store.clone(),
                session.to_owned(),
                agent.into(),
                &turn,
                None,
                None,
                &error,
                0,
            )
            .await
            .is_ok();
            if written {
                let _ = self.leave_line(session, &input.id, Value::Null, Left::Began).await;
            }
            return;
        }
        self.spawn_start(state, session.to_owned(), turn, policy, None, None, 0);
    }

    /// Continue only a line the agent owns. A held message may be the
    /// first one in a new conversation, or a queued one promoted by a
    /// handover. Both must go through the same ask and usage checks.
    pub(super) async fn after_restart(&self, state: &mut State, session: &str) {
        self.after_restart_at(state, session, kuvo_store::now_ms_u64()).await;
    }

    /// `now`: when it was first looked at. What waited for a word since isn't older for that.
    async fn after_restart_at(&self, state: &mut State, session: &str, now: u64) {
        let conversation = state.conversation(session);
        conversation.recovery = Recovery::None;
        if !matches!(conversation.doing, Doing::Idle) || conversation.asked.is_some() {
            return;
        }
        let (line, held, in_turn) = match self.store.admitted_line(session).await {
            Ok(Some(line)) => line,
            Ok(None) => return,
            Err(_) => return self.retry_recovery(state, session),
        };
        if in_turn {
            return;
        }
        // A start or a steer may have reached the agent. Let the normal
        // receipt check settle it before taking a message behind it, or leave it to the person.
        if line.iter().any(|input| !state.conversation(session).left_to_person.contains(&input.id)
            && (input.begins_unanswered() || input.steer_receipt.is_some() || stopped_answer(input)))
        {
            return self.retry_recovery(state, session);
        }
        let parts: Vec<_> = line.iter().filter(|input| !self.may_begin(session, input)).map(|input| input.id.clone()).collect();
        if !parts.is_empty() {
            state.conversation(session).part_waits = Some(super::PartWaits::Restart { at: now });
        }
        let Some(index) = next_in_line(&line, true, false, |id| {
            parts.iter().any(|part| part == id) || held.iter().any(|item| item == id) || line.iter().any(|item| item.id == id && item.is_routine())
        }) else {
            return;
        };
        let next = &line[index];
        if next.is_compaction() {
            return;
        }
        // Lazy repair writes an interrupted end without emitting a turn
        // event. Its time is that of the last row before the interruption.
        let last = match self.store.last_turn_end(session).await {
            Ok(end) => end,
            Err(_) => return self.retry_recovery(state, session),
        };
        let end = last.as_ref();
        let row_at = end.and_then(|row| {
            row["time"]["completed"].as_u64().or_else(|| row["time"]["created"].as_u64())
        });
        let queued_at = match self.store.waiting_since(session, &next.id).await {
            Ok(at) => at.or_else(|| next.other.get("time")?["created"].as_u64())
                .or_else(|| next.other.get("at")?.as_u64()),
            Err(_) => return self.retry_recovery(state, session),
        };
        // Old releases could leave an unpaused line behind for months.
        // Compare both ways: an implausibly fast clock isn't consent either.
        if !row_at.max(queued_at).is_some_and(|at| at > 0 && now.abs_diff(at) <= 86_400_000) {
            if let Some(hold) = &self.hold_old_line {
                let steers = line.iter().filter(|item| item.delivery == Delivery::Steer || selected_to_start(item))
                    .map(|item| item.id.clone()).collect();
                if let Err(error) = hold(session.to_owned(), steers).await {
                    eprintln!("Kuvo could not pause the old queue in {session}: {error}");
                    self.retry_recovery(state, session);
                }
            }
            return;
        }
        // A successful turn whose follow-up was cut short also qualifies.
        // A Stop, failure or missing end isn't permission to start a queue.
        let selected = selected_to_start(next);
        if !selected && !next.held && !end.is_some_and(|row| row["type"] == "idle" &&
            (row["outcome"] == "succeeded" || row["outcome"] == "interrupted" && row["reason"] == "restart"))
        {
            return;
        }
        if state.requests.snapshot().contains_key(session) {
            state.conversation(session).recovery = Recovery::Question;
            let (mut requests, commands, session) = (state.requests.clone(), self.commands.clone(), session.to_owned());
            tokio::spawn(async move {
                while requests.snapshot().contains_key(&session) {
                    if requests.changed().await.is_err() { return }
                }
                if let Some(commands) = commands.upgrade() {
                    let _ = commands.send(Command::AfterRestart { session }).await;
                }
            });
            return;
        }
        if selected {
            if let Err(error) = Box::pin(self.set_delivery(state, session, &next.id, Delivery::Steer, true, true, false)).await {
                eprintln!("Kuvo could not resume Send Now in {session}: {error}");
                self.retry_recovery(state, session);
            }
        } else {
            Box::pin(self.advance(state, session, Some(true))).await;
        }
    }

    fn retry_recovery(&self, state: &mut State, session: &str) {
        state.conversation(session).recovery = Recovery::Checking;
        self.check_steers_soon(state, session);
    }

    /// As the resident starts: a turn an earlier one left unfinished (and
    /// no agent goes on with) is closed when it's first needed, uncertain handoffs are looked at,
    /// and what an earlier resident held for this one goes, each once.
    /// `resumed`: the conversations whose turns go on here. `retried`: those whose turns are tried
    /// again here, their process gone (and their subagents with it).
    pub(super) async fn wake_saved(
        &self,
        state: &mut State,
        resumed: &BTreeSet<String>,
        retried: &BTreeSet<String>,
        headers: Vec<crate::session_store::SessionHeader>,
    ) {
        // Children of a recovered parent are replayed by that parent's own journal.
        // Their portable rows must stay open until that replay has caught up.
        let mut going_on = resumed.clone();
        if !resumed.is_empty() {
            let mut children = BTreeMap::<String, Vec<String>>::new();
            for header in &headers {
                if let Some(parent) = header.parent() {
                    children
                        .entry(parent.into())
                        .or_default()
                        .push(header.id().into());
                }
            }
            let mut pending = resumed
                .iter()
                .cloned()
                .collect::<std::collections::VecDeque<_>>();
            while let Some(parent) = pending.pop_front() {
                if let Some(next) = children.remove(&parent) {
                    for child in next {
                        if going_on.insert(child.clone()) {
                            pending.push_back(child);
                        }
                    }
                }
            }
        }
        going_on.extend(retried.iter().cloned());
        let waiting = self.store.waiting_sessions().await.inspect_err(|error| {
            eprintln!("Kuvo could not list waiting messages, checking each conversation: {error}");
        }).ok();
        for header in headers {
            let session = header.id().to_owned();
            if let Some(child) = state.conversations.get_mut(&session).filter(|c| c.recovering.is_some()) {
                // A retry wakes just this header, without its ancestors. Keep
                // their decision until the child can read its own files.
                child.replay_with_parent = header.parent().is_some() && going_on.contains(&session);
                continue;
            }
            let repair = !going_on.contains(&session) && !self.store.background().has_child(&session);
            // (Before its unfinished turn is closed, which says that the message's start was cut
            // short. A turn that goes on here settles its own.)
            let line = if waiting.as_ref().is_some_and(|ids| !ids.contains(&session)) {
                Ok(None)
            } else if going_on.contains(&session) {
                self.store.line(&session).await
            } else {
                self.store.line_after_restart(&session).await
            };
            // (Closed, and a title an older bridge kept with Codex's directives as words read, as
            // its messages are first needed: one nobody opens stays as it was. One whose turn goes
            // on here has it read now. Its replies are read so a page at a time, as they're read.)
            if repair {
                // (Not closed before what its start left is back in the line.)
                if line.is_ok() {
                    self.store.repair_when_needed([session.clone()]);
                }
            } else if let Err(error) = crate::codex::read_kept_title(&self.store, &session).await {
                eprintln!("Kuvo could not read Codex's citations in {session}: {error}");
            }
            let line = match line {
                Ok(Some(line)) => line,
                Ok(None) => continue,
                Err(error) => {
                    eprintln!("Kuvo could not read what waits in {session}: {error}");
                    state.conversation(&session).unrestored = !going_on.contains(&session);
                    self.check_steers_soon(state, &session);
                    continue;
                }
            };
            // A persisted open-edit hold has no editor after a restart: let its original go on as
            // if Esc had been pressed.
            let released_edit = line.iter().any(|input| input.edit_hold || input.edit_lease != 0);
            if released_edit {
                if let Err(error) = self
                    .store
                    .edit_line(&session, |line| {
                        let mut changed = false;
                        for input in &mut line.inputs {
                            if input.edit_hold || input.edit_lease != 0 {
                                input.edit_hold = false;
                                input.edit_lease = 0;
                                changed = true;
                            }
                        }
                        ((), changed)
                    })
                    .await
                {
                    eprintln!("Kuvo could not release the edited message in {session}: {error}");
                }
            }
            // Nobody hands these over any more: each is settled by its receipt, or with the turn
            // that took it where that goes on here.
            let goes_on = going_on.contains(&session);
            if line.iter().any(|input| input.steer_receipt.as_ref().is_some_and(|receipt| receipt.under_way && !(receipt.taken && goes_on))) {
                let settling = self.store.edit_line(&session, move |line| {
                    for receipt in line.inputs.iter_mut().filter_map(|input| input.steer_receipt.as_mut()) {
                        receipt.under_way = receipt.taken && goes_on;
                    }
                    ((), true)
                }).await;
                if let Err(error) = settling {
                    eprintln!("Kuvo could not settle what was being handed over in {session}: {error}");
                }
            }
            for input in &line {
                if input.start_state == Some(StartState::Handing)
                    && matches!(&state.conversation(&session).doing, Doing::Running(live) | Doing::Stopping(live) if live.id == input.id)
                    && matches!(self.start_seen(&session, input).await, Ok(true))
                {
                    let _ = self.leave_line(&session, &input.id, input.row(), Left::Began).await;
                }
                let Some(child) = input
                    .synthetic
                    .as_ref()
                    .and_then(|note| note.metadata.as_ref())
                    .and_then(|metadata| metadata.get("kuvo"))
                    .and_then(|kuvo| kuvo["relayedTo"].as_str())
                else {
                    continue;
                };
                if let Ok(Some(header)) = self.store.read(child).await {
                    let fields = Value::Object(header.into_fields());
                    if let Some(provider) = fields["model"]["providerID"].as_str() {
                        state.conversation(&session).relays.insert(
                            input.id.clone(),
                            Relay {
                                child: child.into(),
                                provider: provider.into(),
                            },
                        );
                    }
                }
            }
            let admitted = match self.store.restore_admission(&session).await {
                Ok(Some(admitted)) => Some(admitted),
                Ok(None) => continue,
                Err(error) => {
                    eprintln!("Kuvo could not restore the queue in {session}: {error}");
                    if repair {
                        self.retry_recovery(state, &session);
                    }
                    None
                }
            };
            let line = admitted.as_ref().map_or(&line, |(line, ..)| line);
            if line
                .iter()
                .any(|input| input.can_steer_now() && input.delivery == Delivery::Steer)
            {
                state.conversation(&session).step_waiting = true;
            }
            if line.iter().any(|input| input.steer_receipt.is_some() || input.start_state == Some(StartState::Handing) || stopped_answer(input)) {
                self.check_steers_soon(state, &session);
            }
            if let Some((delay, at)) = next_news(line.iter()) {
                self.arm_timer(state, &session, at, delay);
            }
            // With the queue unread, nobody knows what may start: what waits keeps its restart
            // marker, for the next start that can read it.
            let Some((_, held, in_turn)) = &admitted else { continue };
            let kept = line.iter().any(|input| input.held && !input.is_routine());
            if repair && !in_turn && line.iter().any(|input| !input.is_routine() && !input.is_compaction()) {
                Box::pin(self.after_restart(state, &session)).await;
                // Keep a handover marker until the decision is taken.
                let conversation = state.conversation(&session);
                if !kept || conversation.recovery != Recovery::None || conversation.asked.is_some() || conversation.part_waits.is_some() {
                    continue;
                }
            } else {
                // A live turn uses its normal step boundary, except for a
                // person's Send Now. The queue owner decides what it holds.
                for input in line.iter().filter(|input| selected_to_start(input)
                    && input.steer_receipt.is_none() && !input.begins_unanswered()
                    && !input.edit_hold && !held.contains(&input.id))
                {
                    let now = matches!(state.conversation(&session).doing, Doing::Idle) || input.send_now && persons(input);
                    if let Err(error) = Box::pin(self.set_delivery(state, &session, &input.id, Delivery::Steer, true, now, false)).await {
                        eprintln!("Kuvo could not resume Send Now in {session}: {error}");
                    }
                }
                if !kept {
                    continue;
                }
                self.wake(state, &session).await;
            }
            // Do not clear the chosen message's restart marker before its
            // durable user row; another exit can happen during this start.
            let conversation = state.conversation(&session);
            let starting = match &conversation.doing {
                Doing::Starting { id, .. } => Some(id.clone()),
                _ => conversation.waiting.as_ref().map(|wait| wait.id.clone()),
            };
            if let Err(error) = self
                .store
                .edit_line(&session, move |line| {
                    let mut changed = false;
                    for input in &mut line.inputs {
                        if input.held && input.start_state != Some(StartState::Preparing) && starting.as_deref() != Some(input.id.as_str()) {
                            input.held = false;
                            changed = true;
                        }
                    }
                    ((), changed)
                })
                .await
            {
                eprintln!("Kuvo could not release the kept messages in {session}: {error}");
            }
        }
    }
}

impl Service {
    /// A bot's conversation (`header`) as its turn starts: its own agent's memory off, what it's
    /// given of the bot's memory brought up to date, and what changed outside it said ahead of its
    /// message (`crate::bot_memory`).
    pub(super) async fn bot_memory(
        &self,
        session: &str,
        header: &serde_json::Map<String, Value>,
        turn: &mut crate::session::TurnInput,
    ) {
        let Some(folder) = crate::bot_memory::bot_folder(&self.settings.home, session, header) else {
            return;
        };
        turn.bot = true;
        // (What a Claude Code taken up from before the update saved meanwhile, once.)
        let home = self.settings.home.clone();
        let _ = tokio::task::spawn_blocking(move || crate::bot_memory::bring_over_again(&home, &folder)).await;
        // (The agent it runs on, whichever account or OpenCode provider.)
        let agent = crate::accounts::Provider::of_model(&turn.model.provider)
            .map_or_else(|| turn.model.provider.clone(), |provider| provider.kind.name().to_owned());
        // (A retry's words may go unsaid, its agent having seen the message: nothing is said in them.)
        let prompt = matches!(turn.kind, TurnKind::Prompt(_)) && !turn.is_retry();
        match self.store.memory_at_start(session, &self.settings.home, &agent, prompt).await {
            Ok(Some(Some(note))) => {
                if let TurnKind::Prompt(prompt) = &mut turn.kind {
                    prompt.text = format!("{note}\n\n{}", prompt.text);
                }
            }
            Ok(_) => {}
            Err(error) => eprintln!("Kuvo could not give the bot in {session} its memory: {error}"),
        }
    }
}

/// What an agent is told as its turn starts: your instructions for every session (kept for all
/// your computers), then Kuvo's own for its conversation, and a sentence on the skills you
/// added (where there are any), a paragraph apart.
pub(super) fn with_yours(home: &std::path::Path, conversation: String) -> String {
    let given = kuvo_store::your_instructions::read(home);
    let queue = if [conversation.as_str(), given.as_str()].iter()
        .any(|text| kuvo_store::queue_session::choice(text) == Some(false)) {
        kuvo_store::queue_session::INSTRUCTIONS
    } else {
        kuvo_store::queue_preferences::instructions(home)
    };
    let yours = kuvo_store::your_instructions::told(&given);
    let skills = crate::skills::told(home).unwrap_or_default();
    // Older rentals can update Kuvo without getting the template's system tools.
    let rental = if std::env::var("KUVO_RENTAL_TOOLS").as_deref() == Ok("1") {
        "This sandbox has rootless Docker and Compose. Install Ubuntu build packages with `kuvo-install <package> ...` (names only, no general sudo)."
    } else {
        ""
    };
    let commands = "Run commands that may take more than about a minute in the background, including builds, test batches and scenario runs. Never wait for them in the foreground or in a sleep loop. You can read steered messages only between steps.";
    [yours.as_deref().unwrap_or_default(), &conversation, skills, queue, rental, commands]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}
