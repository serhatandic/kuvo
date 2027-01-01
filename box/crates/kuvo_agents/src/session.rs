//! Shared contract for conversations run by an agent adapter.

use crate::{hold::TurnNote, runtime::AdapterCall};
use serde_json::{Map, Value};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Stored as the agent's own slot of the conversation's `agent.json`
/// (`threads.<provider>.state`), beside the inbox and other agents' slots.
/// Keys and values within this object belong to the adapter.
pub type VendorState = Map<String, Value>;

pub struct SessionContext {
    pub session_id: String,
    pub directory: PathBuf,
    pub state: VendorState,
    /// Where its agent says what it keeps going besides its turn: commands it left running, and
    /// other tasks.
    pub background: crate::background::Background,
    /// Kuvo's own calls that wait for the person, which what they write ends.
    pub person_waits: crate::person_waits::PersonWaits,
    /// Where its agent offers a turn it began on its own, between prompts.
    pub own_turns: OwnTurns,
    /// The resident’s durable inbox, for background completions it must deliver itself.
    pub completion_inbox: Option<crate::session_store::SessionStore>,
}

/// A turn an agent began on its own (after work it left running ended), offered to the
/// resident: `taken` says whether a turn there takes it (`TurnKind::AgentStarted`). Its reply
/// shows as any other does, with nothing said before it.
pub struct OwnTurn {
    pub session: String,
    pub provider: String,
    pub service_result: bool,
    pub taken: tokio::sync::oneshot::Sender<bool>,
}

/// The resident's end for turns agents begin on their own. An idle native
/// thread can be opened during holder adoption, before SessionRuns exists:
/// those clones wait for the same endpoint. Default is for standalone
/// adapter contexts with no resident (they decline autonomous turns).
#[derive(Clone, Default)]
pub struct OwnTurns(
    Option<tokio::sync::watch::Sender<Option<tokio::sync::mpsc::UnboundedSender<OwnTurn>>>>,
    Arc<std::sync::atomic::AtomicBool>,
    Option<
        tokio::sync::watch::Sender<Option<tokio::sync::mpsc::UnboundedSender<RoutineAdmission>>>,
    >,
);

pub(crate) enum RoutineAdmission {
    Between { session: String, waiting: std::sync::Weak<()> },
    Admitted {
        session: String,
        input: crate::inbox::Input,
    },
    Retracted {
        session: String,
        id: String,
    },
}

impl OwnTurns {
    pub fn new(sender: tokio::sync::mpsc::UnboundedSender<OwnTurn>) -> Self {
        Self(
            Some(tokio::sync::watch::channel(Some(sender)).0),
            Default::default(),
            None,
        )
    }

    pub(crate) fn deferred() -> Self {
        Self(
            Some(tokio::sync::watch::channel(None).0),
            Default::default(),
            Some(tokio::sync::watch::channel(None).0),
        )
    }

    pub(crate) fn connect(
        &self,
        sender: tokio::sync::mpsc::UnboundedSender<OwnTurn>,
        routines: tokio::sync::mpsc::UnboundedSender<RoutineAdmission>,
    ) {
        self.1.store(false, std::sync::atomic::Ordering::Release);
        if let Some(endpoint) = &self.0 {
            endpoint.send_replace(Some(sender));
        }
        if let Some(endpoint) = &self.2 {
            endpoint.send_replace(Some(routines));
        }
    }

    /// The adapter has finished native work but is keeping a question open.
    /// Its signal expires as soon as it starts work again or the turn ends.
    pub(crate) fn between_turns(&self, session: &str, waiting: &Arc<()>) {
        if let Some(sender) = self.2.as_ref().and_then(|endpoint| endpoint.borrow().clone()) {
            let _ = sender.send(RoutineAdmission::Between {
                session: session.into(),
                waiting: Arc::downgrade(waiting),
            });
        }
    }

    pub(crate) fn routine_admitted(&self, session: &str, input: crate::inbox::Input) {
        if let Some(sender) = self
            .2
            .as_ref()
            .and_then(|endpoint| endpoint.borrow().clone())
        {
            let _ = sender.send(RoutineAdmission::Admitted {
                session: session.into(),
                input,
            });
        }
    }

    pub(crate) fn routine_retracted(&self, session: &str, id: &str) {
        if let Some(sender) = self
            .2
            .as_ref()
            .and_then(|endpoint| endpoint.borrow().clone())
        {
            let _ = sender.send(RoutineAdmission::Retracted {
                session: session.into(),
                id: id.into(),
            });
        }
    }

    pub(crate) fn mark_handover(&self) {
        self.1.store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn handing_over(&self) -> bool {
        self.1.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Offers one: whether it's taken (never, with no resident to take it).
    pub async fn offer(&self, session: &str, provider: &str) -> bool {
        self.offer_result(session, provider, false).await
    }

    /// A continuation after a service stopped still belongs in the
    /// conversation. Its starter has already had the answer.
    pub(crate) async fn offer_result(&self, session: &str, provider: &str, service_result: bool) -> bool {
        let Some(endpoint) = &self.0 else { return false };
        let mut ready = endpoint.subscribe();
        let sender = {
            let Ok(current) = ready.wait_for(Option::is_some).await else { return false };
            current.as_ref().cloned()
        };
        let Some(sender) = sender else { return false };
        let (taken, answer) = tokio::sync::oneshot::channel();
        let offer = OwnTurn {
            service_result,
            session: session.into(),
            provider: provider.into(),
            taken,
        };
        sender.send(offer).is_ok() && answer.await.unwrap_or(false)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelRef {
    /// Model provider ID, including any account suffix.
    #[serde(rename = "providerID")]
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PromptFile {
    pub uri: String,
    pub mime: String,
    pub name: Option<String>,
    pub path: Option<PathBuf>,
    /// Base64 for an inline attachment.
    pub data: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Prompt {
    /// Kuvo's stable ID for this message. Keep it when retrying or steering.
    pub id: String,
    pub text: String,
    pub files: Vec<PromptFile>,
    pub synthetic: bool,
    /// An asynchronous card's answer uses the durable user-message line,
    /// but keeps the adapter's dismissal semantics.
    pub card_answer: Option<CardAnswer>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CardAnswer {
    Submitted,
    Dismissed,
    DismissedWithoutReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionMode {
    AskFirst,
    ApproveAll,
}

#[derive(Clone)]
pub enum TurnKind {
    Prompt(Prompt),
    /// A summary turn: `automatic` when Kuvo started it at the limit, not the person.
    Compact { automatic: bool },
    /// A turn the agent started itself between prompts.
    AgentStarted,
    /// `Adoption::attach` has already installed the holder's reader. Connect
    /// that reader to this sink and resume at the saved replay boundary.
    Recover {
        note: TurnNote,
    },
}

#[derive(Clone)]
pub struct TurnInput {
    pub id: String,
    pub kind: TurnKind,
    pub model: ModelRef,
    pub instructions: String,
    pub permissions: PermissionMode,
    pub plan: bool,
    /// Withdraw a new process start that's waiting for memory before this turn.
    pub start_cancel: tokio_util::sync::CancellationToken,
    /// A bot's conversation: Kuvo gives it the bot's memory, so its agent's own memory is off.
    pub bot: bool,
}

impl TurnInput {
    /// Another attempt at a turn whose process went: its prompt asks the agent to carry on, under
    /// an ID of its own, and the turn's message and rows are in the conversation already.
    pub(crate) fn is_retry(&self) -> bool {
        matches!(&self.kind, TurnKind::Prompt(prompt) if prompt.id != self.id)
    }
}

/// A conversation on an account. Implementations may share a process between
/// threads. The resident serializes starts on each thread.
pub trait Thread: Send + Sync {
    /// Begin a run or connect a recovered run to the sink. Return once the
    /// adapter can accept turn controls. A running protocol task may emit
    /// events and await answers before and after this method returns.
    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>>;

    /// The adapter's own conversation files, which count as part of its
    /// working area when the resident checks tool permissions.
    fn owns_path(&self, _path: &Path) -> bool {
        false
    }

    /// Whether its turns take a message partway through. Others use the
    /// resident's cancel/resume at the next reported step.
    fn takes_steers(&self) -> bool {
        true
    }

    /// Stop a spawned native task, not the conversation that launched it.
    fn stop_child<'a>(&'a self, _child: &'a str) -> AdapterCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Other native background tasks, distinct from child turns and commands, stopped in place.
    fn stop_helpers(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// A direct message port for a child native thread the parent still knows.
    fn child_input<'a>(
        &'a self,
        _child: &'a str,
        _answer: Option<CardAnswer>,
    ) -> AdapterCall<'a, Option<crate::subagent::ChildSender>> {
        Box::pin(async { Ok(None) })
    }

    /// The native parent's note for a child the agent still knows.
    fn relay_note<'a>(
        &'a self,
        _child: &'a str,
        _text: String,
        _running: bool,
    ) -> AdapterCall<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }

    /// The parent's maker tells whether it passed a relayed message on.
    fn discard_own(&self) -> AdapterCall<'_, bool> {
        Box::pin(async { Ok(false) })
    }

    fn passed_on<'a>(&'a self, _child: &'a str) -> AdapterCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Whether the agent's own conversation has the message `id`, which was to begin a turn as Kuvo
    /// ended. `None` where it can't be asked, or can't say.
    fn has_message<'a>(&'a self, _id: &'a str) -> AdapterCall<'a, Option<bool>> {
        Box::pin(async { Ok(None) })
    }

    /// Whether `has_message` ever says: a `None` is then only for now.
    fn says_what_it_has(&self) -> bool {
        false
    }

    /// Look for a previously uncertain delivery in the native conversation.
    /// Return `None` while it is still uncertain.
    fn resolve_steer(&self, _receipt: SteerReceipt) -> AdapterCall<'_, Option<bool>> {
        Box::pin(async { Ok(None) })
    }
}

pub trait ActiveTurn: Send + Sync {
    /// The receipt a message handed to this turn will have, known before it
    /// is sent. The resident saves it first, so after a crash it settles the
    /// message through `Thread::resolve_steer` instead of sending it again.
    fn steer_receipt(&self, _prompt: &Prompt) -> Option<SteerReceipt> {
        None
    }

    fn steer(&self, _prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(async { Ok(Steer::Declined) })
    }

    /// The same, for an agent that answers only once it has read the message, so when its step is
    /// over: `handed` says it was given to it. (Others answer as soon as it is.)
    fn steer_handing(&self, prompt: Prompt, _handed: tokio::sync::oneshot::Sender<()>) -> AdapterCall<'_, Steer> {
        self.steer(prompt)
    }

    /// Start a native continuation only while parked on asynchronous questions.
    /// Never treat routine news as a reply to the person’s card.
    fn resume_routine(&self, _prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(async { Ok(Steer::Declined) })
    }

    /// Ask the adapter to stop. The protocol task then reports the outcome
    /// through the sink.
    fn interrupt(&self) -> AdapterCall<'_, ()>;

    /// Take back a prompt that never began. A native inbox, if any, must not
    /// keep the timed-out prompt waiting to run behind its successor.
    fn abort_start(&self) -> AdapterCall<'_, ()> {
        self.interrupt()
    }

    /// Whether stopping it now, between two steps, ends nothing it started: then its work can go
    /// on from here on another model. (Its subagents, and what it asks, Kuvo knows itself.)
    fn leave(&self) -> AdapterCall<'_, Leave> {
        Box::pin(async { Ok(Leave::Now) })
    }
}

/// Whether a turn can be left between two steps (`ActiveTurn::leave`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Leave {
    Now,
    /// Not while what it left running goes on: stopping the turn would end that too.
    LeftRunning,
    /// Its agent doesn't say what a stop would end: only its next turn can run elsewhere.
    Never,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Steer {
    /// It has the message. When it reads it, it says so in its turn (`TurnEvent::Message`).
    Accepted,
    Declined,
    /// The vendor may have taken it. Resolve by its receipt before retrying.
    InDoubt(SteerReceipt),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SteerReceipt {
    pub thread: String,
    /// Empty when the native protocol can prove acceptance by message ID but
    /// cannot prove refusal of the handoff to a named turn.
    pub turn: String,
    pub message: String,
    /// The held process that can prove whether a card answer ever left.
    pub holder: Option<String>,
}

/// An adapter confirmed that its owned process has gone away during startup.
#[derive(Debug)]
struct ProcessLost(Box<dyn std::error::Error + Send + Sync>);
impl std::fmt::Display for ProcessLost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.0, f)
    }
}
impl std::error::Error for ProcessLost {}
pub(crate) fn process_lost(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, ProcessLost(error.into()))
}
pub(crate) fn is_process_lost(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|error| error.is::<ProcessLost>())
}

pub(crate) const PROCESS_CARRY_ON: &str = "Your previous step was interrupted when your process stopped. Carry on with the user's request and any added messages from where you left off; check what already happened before repeating any actions.";

/// What an agent that has the message already is told as the turn goes on on another model.
pub(crate) const SWITCH_CARRY_ON: &str = "Carry on with my last message from where you left off: you're on another model now.";

/// Why a turn has another native attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Again {
    /// Its process went.
    Process,
    /// It was put on another model.
    Switched,
}

impl Again {
    /// What its agent is asked: the message the turn began with, as `original` where it's known,
    /// for one that never saw it.
    pub(crate) fn asks(self, original: Option<&str>) -> String {
        match (self, original.filter(|text| !text.is_empty())) {
            (Self::Process, Some(text)) => format!("{PROCESS_CARRY_ON}{ORIGINAL}{text}"),
            (Self::Process, None) => PROCESS_CARRY_ON.to_owned(),
            (Self::Switched, Some(text)) => text.to_owned(),
            (Self::Switched, None) => SWITCH_CARRY_ON.to_owned(),
        }
    }

    /// The message itself in what an earlier attempt was asked (`asks`), if it had it.
    pub(crate) fn original(asked: &str) -> Option<&str> {
        match asked.strip_prefix(PROCESS_CARRY_ON) {
            Some(rest) => rest.strip_prefix(ORIGINAL),
            None => (asked != SWITCH_CARRY_ON).then_some(asked),
        }
    }
}

const ORIGINAL: &str = "\n\nOriginal message:\n";

/// What a native maker needs before the original user prompt. A maker that took the same
/// message in an earlier attempt is asked to carry on, not to run it twice.
#[derive(Default)]
pub struct Handover {
    pub history: Option<String>,
    pub has_prompt: bool,
    pub(crate) process_recovery: bool,
    pub(crate) carries: bool,
    pub(crate) files: Vec<PromptFile>,
    pub(crate) native: Option<String>,
}
impl Handover {
    pub fn apply(self, prompt: &mut Prompt) {
        if self.has_prompt {
            prompt.text = if self.process_recovery {
                PROCESS_CARRY_ON
            } else {
                SWITCH_CARRY_ON
            }.into();
            prompt.files.clear();
        }
        prompt.files.extend(self.files);
        if let Some(history) = self.history {
            prompt.text = format!("{history}\n\nUser message:\n{}", prompt.text);
        }
    }
}

/// Events are sent in adapter order. When a holder frame generates several
/// events, assign them stable ordinals so recovery can recognize each event.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Position {
    pub sequence: u64,
    pub ordinal: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    Live,
    Replay,
}

#[derive(Clone, Debug)]
pub struct EventEnvelope {
    pub position: Option<Position>,
    pub delivery: Delivery,
    pub event: TurnEvent,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextKind {
    Text,
    Reasoning,
}

#[derive(Clone, Debug)]
pub enum ToolOutput {
    Text(String),
    File {
        uri: String,
        mime: String,
        name: Option<String>,
    },
}

/// A tool call that finished, as its agent said: told so what it made is kept with the
/// conversation's outputs.
#[derive(Clone, Debug)]
pub struct FinishedTool {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub content: Vec<ToolOutput>,
    pub metadata: Map<String, Value>,
}

impl FinishedTool {
    /// The call from `event`, where it's one that finished well.
    pub fn of(event: &TurnEvent) -> Option<Self> {
        let TurnEvent::Tool {
            id,
            name,
            state: ToolState::Completed { input, content },
            metadata,
        } = event
        else {
            return None;
        };
        Some(Self {
            id: id.clone(),
            name: name.clone(),
            input: input.clone(),
            content: content.clone(),
            metadata: metadata.clone(),
        })
    }
}

#[derive(Clone, Debug)]
pub enum ToolState {
    Streaming(String),
    Running {
        input: Value,
    },
    Completed {
        input: Value,
        content: Vec<ToolOutput>,
    },
    Failed {
        input: Value,
        content: Vec<ToolOutput>,
        error: TurnError,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost: Option<f64>,
    /// The model that answered this step, when the agent reports it.
    pub model: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TurnError {
    pub kind: String,
    pub message: String,
    pub status: Option<u16>,
    pub limit: Option<Limit>,
}

impl std::fmt::Display for TurnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TurnError {}

impl TurnError {
    /// An adapter failed before it could report the turn. Keep the distinction
    /// between an uncertain delivery and a failed start for the inbox. System
    /// errors belong in the resident log, never in either copy of the outcome.
    pub(crate) fn starting(provider: &str, error: &io::Error) -> Self {
        use io::ErrorKind::*;
        if let Some(cause) = error.get_ref() {
            // A confirmed exit may carry the adapter's own redacted explanation.
            let reason = cause.downcast_ref::<ProcessLost>().map_or(cause, |lost| lost.0.as_ref());
            if let Some(reported) = reason.downcast_ref::<Self>() {
                return reported.clone();
            }
        }
        let agent = crate::accounts::Provider::of_model(provider)
            .map_or("The agent", |provider| provider.kind.display_name());
        let connection = error.kind() == ConnectionAborted;
        let message = if connection {
            format!("Kuvo lost its connection to {agent}. Check the conversation before trying again.")
        } else if error.get_ref().is_none() || error.raw_os_error().is_some()
            || matches!(error.kind(), TimedOut | BrokenPipe | UnexpectedEof | ConnectionReset |
                ConnectionRefused | NotConnected | AddrInUse | AddrNotAvailable | NetworkDown |
                NetworkUnreachable | HostUnreachable)
            || error.get_ref().is_some_and(|source| source.is::<io::Error>())
        {
            format!("{agent} didn't start. Try again.")
        } else {
            let message = error.to_string();
            if message.is_empty() { format!("{agent} didn't start. Try again.") } else { message }
        };
        Self {
            kind: if connection { "agent-connection-lost" } else { "agent" }.into(),
            message, status: None, limit: None,
        }
    }

    /// A plan refusal won't go away at a usage reset. Prefer the adapter's
    /// code. Older agents sometimes supply only a generic failure and prose.
    pub(crate) fn billing(code: Option<&str>, status: Option<u16>, words: &str) -> Option<Self> {
        let code = code.unwrap_or_default().to_ascii_lowercase();
        let refused = status == Some(402) || match code.as_str() {
            "billing_error" | "billingerror" | "provider.billing" | "payment_required"
            | "paymentrequired" | "subscription_required" | "subscription_expired"
            | "insufficient_credits" | "insufficient_quota" => true,
            "" | "unknown" | "other" | "provider.unknown" | "invalid_request"
            | "api_error" | "error" if !matches!(status, Some(401 | 429)) => {
                let lower = words.to_ascii_lowercase().replace('’', "'");
                lower.contains("can't use your claude subscription")
                    || lower.contains("payment is past due")
                    || lower.contains("subscription_required")
                    || lower.contains("your subscription has expired")
                    || lower.contains("credit balance is too low")
            }
            _ => false,
        };
        refused.then(|| Self {
            kind: kuvo_store::plan_refusal::KIND.into(),
            message: "This account’s plan is inactive.".into(),
            status,
            limit: None,
        })
    }

    /// As clients read it: `{type, message, status?, limit?}`.
    pub fn reason(&self) -> Value {
        let mut reason = serde_json::json!({"type":self.kind,"message":self.message});
        if let Some(status) = self.status {
            reason["status"] = serde_json::json!(status);
        }
        if let Some(limit) = &self.limit {
            let scope = match limit.scope {
                LimitScope::Provider => "provider",
                LimitScope::Model => "model",
            };
            reason["limit"] = serde_json::json!({"scope":scope});
            if let Some(at) = limit.resets_at {
                reason["limit"]["resetsAt"] = serde_json::json!(at);
            }
        }
        reason
    }
}

pub use kuvo_protocol::usage_limit::LimitScope;

#[derive(Clone, Debug)]
pub struct Limit {
    pub scope: LimitScope,
    pub resets_at: Option<u64>,
    /// Requests too close together, rather than the plan's allowance.
    pub brief: bool,
}

#[derive(Clone, Debug)]
pub enum Outcome {
    Succeeded,
    Failed(TurnError),
    Interrupted,
    /// Its native process is known gone, so a new attempt may safely resume.
    AgentExited(Option<TurnError>),
}

/// How this attempt started. A send can still be awaiting a native receipt.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PromptDelivery {
    AgentStarted,
    Unsent,
    Sent,
    Unconfirmed,
}

#[derive(Clone, Debug)]
pub struct TurnResult {
    pub outcome: Outcome,
    pub took_prompt: bool,
    pub missed: Vec<String>,
}

/// One reading of the plan's limits an agent heard in a turn, as the limits
/// ring keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanLimitReading {
    pub windows: Vec<LimitWindow>,
    /// The sign-in it was heard under, as a fingerprint of who's signed in
    /// (never the secret). A reading under one that isn't the account's now
    /// counts for no one.
    pub sign_in: Option<String>,
}

/// Whether the maker could supply a plan reading for this sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectPlanStatus {
    Ready,
    NoPlan,
    Failed,
    TimedOut,
    Changed,
}

/// Facts available from a direct account read, not a turn notification.
#[derive(Clone, Debug)]
pub struct DirectPlanReading {
    pub reading: PlanLimitReading,
    pub plan: Option<String>,
    pub extra_usage: Option<PlanSpend>,
    pub credits: Option<f64>,
    pub resets: Option<ResetInventory>,
    pub reset_unreadable: Option<String>,
    pub status: DirectPlanStatus,
    pub only_resets: bool,
}
impl DirectPlanReading {
    pub fn failed(sign_in: String, status: DirectPlanStatus) -> Self {
        let mut reading = Self::windows(PlanLimitReading {
            windows: vec![],
            sign_in: Some(sign_in),
        });
        reading.status = status;
        reading
    }

    pub fn windows(reading: PlanLimitReading) -> Self {
        Self {
            reading,
            plan: None,
            extra_usage: None,
            credits: None,
            resets: None,
            reset_unreadable: None,
            status: DirectPlanStatus::Ready,
            only_resets: false,
        }
    }
}
#[derive(Clone, Debug)]
pub struct PlanSpend {
    pub amount: f64,
    pub limit: Option<f64>,
    pub resets_at: Option<u64>,
}
#[derive(Clone, Debug)]
pub struct ResetInventory {
    pub count: u32,
    /// When its maker was asked. It can be from an earlier ask than the limits beside it.
    pub read: u64,
    pub targets: Vec<ResetTarget>,
    pub refills: Vec<String>,
    pub display_expiries: Option<Vec<u64>>,
}
#[derive(Clone, Debug)]
pub struct ResetTarget {
    pub id: String,
    pub expires_at: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetOutcome {
    Reset,
    AlreadyRedeemed,
    NothingToReset,
    NoReset,
    NotNow,
    MakerNotNow(Option<u64>),
    MakerNoReset,
    MakerFailed,
    Failed,
    Unknown,
    Unconfirmed,
}

/// One of a plan's limits, as its maker says it stands.
#[derive(Clone, Debug, PartialEq)]
pub struct LimitWindow {
    /// Its maker's own name for it: `five_hour`, `seven_day`, `seven_day_sonnet`.
    pub id: String,
    /// How much of it is used, from 0 to 1.
    pub used: f64,
    /// How long it is, in minutes (300: five hours; 10080: a week).
    pub minutes: Option<u32>,
    /// When it starts over, in ms since 1970, when its maker says.
    pub resets_at: Option<u64>,
    /// The model it's for, as its maker names it; none for the whole plan's.
    pub model: Option<String>,
}

/// When an agent reads a message it took during its turn. Taking one says only that the agent
/// has it: what it was already writing comes from before it read the message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageRead {
    /// Replay starts with this message. Earlier steps of the same turn won't be repeated.
    ReplayStart,
    /// It has read it: all it writes from here on comes after.
    Now,
    /// It took it and doesn't say when it reads it: that's once the step under way has ended,
    /// with its tools.
    AfterStep,
    /// It took it, and names it once it reads it: one it hasn't named as its turn ends, it missed.
    Later,
    /// It keeps it past the end of this turn, and reads it as its next one starts.
    NextTurn,
}

#[derive(Clone, Debug)]
pub enum TurnEvent {
    /// The native agent has begun this specific prompt, even before its first
    /// model output. Not a synthetic step the adapter opens before sending.
    PromptStarted,
    StepStarted {
        model: Option<ModelRef>,
    },
    TextDelta {
        kind: TextKind,
        /// Native content block key when text and reasoning can interleave.
        block: Option<String>,
        delta: String,
    },
    /// Authoritative contents of a native block, including any missed stream pieces.
    TextSnapshot { kind: TextKind, block: String, text: String },
    /// The structured questions that belong to an agent message, after its text has streamed.
    Questions {
        id: String,
        block: String,
        questions: Vec<(String, Vec<String>)>,
    },
    Tool {
        id: String,
        name: String,
        state: ToolState,
        metadata: Map<String, Value>,
    },
    StepEnded {
        usage: Option<Usage>,
        finish: Option<String>,
        error: Option<TurnError>,
    },
    /// The agent reached a real boundary during its turn (not the synthetic closing rows).
    StepBoundary,
    /// Where it stands with a message handed to it during its turn (`ActiveTurn::steer`), by the
    /// message's own ID: its row goes in the conversation where the agent read it. Saying it
    /// again changes nothing.
    Message {
        id: String,
        read: MessageRead,
    },
    Context {
        used: Option<u64>,
        window: Option<u64>,
    },
    ContextCleared,
    /// What the turn cost besides its steps' own costs, in dollars: an agent
    /// that says what it spent once per turn.
    Cost(f64),
    /// A running total for one native conversation. The counter advances
    /// only when the corresponding charge is committed.
    CumulativeCost {
        counter: String,
        previous: f64,
        total: f64,
        bill: bool,
    },
    /// Where the plan's limits stand, as the agent heard in this turn: for
    /// the account the turn runs on (the plan limits' ring, 5.4).
    PlanLimit(PlanLimitReading),
    RanOn(String),
    Notice(String),
    /// Its model didn't answer, and its agent tries again: what it failed with, in the engine's
    /// words (`{type, message, limit?}`).
    Retrying(Value),
    CompactionStarted,
    CompactionEnded {
        succeeded: bool,
    },
    /// The adapter found only a suffix of the turn while replaying it.
    ReplayGap,
    ReplayCaughtUp,
    /// The title its agent gave the conversation, for one still without one.
    Titled(String),
    Finished(TurnResult),
}

#[derive(Clone, Debug)]
pub struct PermissionAsk {
    /// Stable within this turn, including when the native ask is replayed.
    pub id: String,
    pub tool_call_id: Option<String>,
    pub action: String,
    pub resources: Vec<String>,
    pub save: Vec<String>,
    pub message: Option<String>,
    pub metadata: Map<String, Value>,
    pub already_weighed: bool,
    pub unclassified: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Once,
    Always,
    Reject,
}

/// A permission ask's answer: what to do, and the words a denial carries to the agent.
#[derive(Clone, Eq, PartialEq)]
pub struct PermissionReply {
    pub decision: Decision,
    pub message: Option<String>,
}

impl std::fmt::Debug for PermissionReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.message {
            Some(words) => write!(f, "{:?}({} chars)", self.decision, words.chars().count()),
            None => write!(f, "{:?}", self.decision),
        }
    }
}

/// The most characters a denial carries to an agent.
const MAX_DENIAL_CHARS: usize = 2_000;

impl PermissionReply {
    pub fn new(decision: Decision) -> Self {
        Self { decision, message: None }
    }

    /// A denial with the words the agent should hear, if any, trimmed and capped at 2,000
    /// characters on a char boundary with an ellipsis.
    pub fn denied(message: Option<String>) -> Self {
        let words = message
            .map(|words| words.trim().to_owned())
            .filter(|words| !words.is_empty())
            .map(|words| {
                if words.chars().count() > MAX_DENIAL_CHARS {
                    let mut cut: String = words.chars().take(MAX_DENIAL_CHARS - 1).collect();
                    cut.push('…');
                    cut
                } else {
                    words
                }
            });
        Self { decision: Decision::Reject, message: words }
    }

    /// The denial's words, when there are any.
    pub fn words(&self) -> Option<&str> {
        self.message.as_deref().filter(|words| !words.trim().is_empty())
    }
}

impl From<Decision> for PermissionReply {
    fn from(decision: Decision) -> Self {
        Self::new(decision)
    }
}

impl PartialEq<Decision> for PermissionReply {
    fn eq(&self, other: &Decision) -> bool {
        self.decision == *other
    }
}

impl PartialEq<PermissionReply> for Decision {
    fn eq(&self, other: &PermissionReply) -> bool {
        *self == other.decision
    }
}

// Saved ask replies keep the v1 shape (`{"permission":"reject"}`); replies.rs carries the words
// beside it in the additive `permissionMessage` field.
impl serde::Serialize for PermissionReply {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(&self.decision, serializer)
    }
}

impl<'de> serde::Deserialize<'de> for PermissionReply {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::new(<Decision as serde::Deserialize>::deserialize(deserializer)?))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Preflight {
    /// The resident has no policy that should override the adapter here.
    NoOverride,
    Ask,
    Deny,
    PathRefused,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FormOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum FieldKind {
    String {
        options: Vec<FormOption>,
        custom: bool,
        format: Option<String>,
    },
    MultiSelect {
        options: Vec<FormOption>,
        custom: bool,
    },
    Boolean,
    External {
        url: Option<String>,
    },
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Field {
    pub key: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: bool,
    pub kind: FieldKind,
}

impl Field {
    /// What it asks, `title` where it says nothing itself.
    pub(crate) fn asks<'a>(&'a self, title: &'a str) -> &'a str {
        self.description.as_deref().or(self.title.as_deref()).unwrap_or(title)
    }

    /// What a question with one choice offered, with the one picked, as an app shows it again.
    pub(crate) fn one_choice(&self, picked: Option<&Value>) -> Option<Value> {
        let FieldKind::String { options, custom, format: None } = &self.kind else { return None };
        let picked = picked?.as_str().filter(|_| !options.is_empty())?;
        let options: Vec<_> = options.iter().map(|option| serde_json::json!({
            "value": option.value, "label": option.label, "description": option.description,
        })).collect();
        Some(serde_json::json!({"key": self.key, "options": options, "custom": custom, "picked": picked}))
    }

    /// Native option IDs can be opaque. The agent needs the choice the user saw.
    pub(crate) fn answer_text(&self, value: Option<&Value>) -> String {
        let options = match &self.kind {
            FieldKind::String { options, .. } | FieldKind::MultiSelect { options, .. } => options,
            _ => return field_text(value),
        };
        let label = |value: &Value| {
            options.iter().find(|option| value == option.value.as_str())
                .map_or_else(|| field_text(Some(value)), |option| option.label.clone())
        };
        match value {
            Some(Value::Array(values)) => values.iter().map(label).collect::<Vec<_>>().join(", "),
            Some(value) => label(value),
            None => String::new(),
        }
    }
}

pub(crate) fn field_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join(", "),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct QuestionAsk {
    pub id: String,
    pub title: String,
    pub fields: Vec<Field>,
    pub tool_call_id: Option<String>,
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Answer {
    /// Field values submitted by the client.
    Submitted(Map<String, Value>),
    /// An asynchronous question's answer is in the durable message line.
    /// The adapter must not send it a second time from its card task.
    Queued {
        message: String,
        #[serde(default)]
        dismissed: bool,
    },
    Dismissed {
        reason: Option<String>,
    },
}

/// The resident owns the transcript, account policy and outstanding asks.
/// Keep ask futures off the native output reader so it can process cancellation
/// and further output. A cancelled or retired sink completes pending asks.
pub trait AskSink: Send + Sync {
    /// Identify a verified child on the parent's permission card.
    fn for_caller(&self, _caller: &str) -> Option<Arc<dyn AskSink>> {
        None
    }
    fn for_role(&self, _rules: Vec<crate::permissions::Rule>) -> Option<Arc<dyn AskSink>> {
        None
    }
    /// This turn's rules for its agent's work once the turn is over (a hook it runs between
    /// turns): what they let go, goes; with no one to ask then, what they'd ask about is refused.
    fn after_turn(&self) -> Option<Arc<dyn AskSink>> {
        None
    }
    /// The rules that hold something back in this conversation, as they are now, for an agent that
    /// asks only where it's told to.
    fn held(&self) -> AdapterCall<'_, Vec<crate::permissions::Rule>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Whether you said of anything that it's never allowed, or asked about, here.
    fn said(&self) -> AdapterCall<'_, bool> {
        Box::pin(async { Ok(false) })
    }
    /// As [`Self::preflight`], by what you said yourself alone (Settings › Permissions, this
    /// session's own): for an agent that asks on its own about what its approval asks about.
    fn by_what_you_said(&self, ask: PermissionAsk) -> AdapterCall<'_, Preflight> {
        self.preflight(ask, true)
    }
    /// Apply resident policy before the adapter applies its native policy.
    /// This never creates an interactive ask. Set `native_plan` if the
    /// adapter enforces plan mode on its own.
    fn preflight(&self, ask: PermissionAsk, native_plan: bool) -> AdapterCall<'_, Preflight>;
    /// Show the ask until it's answered. Keep `ask.id` the agent's own, so a
    /// replay after a resident update shows the same ask, once. An interruption
    /// cancels the step without a decision. During handover leave the native
    /// request unanswered for the next resident, which asks again.
    fn permission(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionReply>;
    /// For a check whose native protocol only has yes and no. An interrupted
    /// call would be sent back as a denial, so the agent can't withdraw it.
    fn permission_needing_decision(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        self.permission(ask)
    }
    fn question(&self, ask: QuestionAsk) -> AdapterCall<'_, Answer>;
    /// Release a native question after the card is stored. Other forms still wait.
    fn post_question(&self, ask: QuestionAsk) -> AdapterCall<'_, Answer> {
        self.question(ask)
    }

    /// Whether an ask of this turn waits for the person now.
    fn waits_for_an_answer(&self) -> bool {
        false
    }

    /// During a handover, distinguish a request still waiting for the person from one
    /// whose answer is being computed or delivered. External sinks without an ask book
    /// may conservatively leave their requests for the next resident.
    fn wait_for_pending_ask<'a>(&'a self, _id: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Withdraw an ask the vendor cancelled. The matching future resolves as
    /// a rejection or dismissal. Calling again after resolution is harmless.
    fn cancel_ask<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()>;

    /// A native form closed, possibly because we released it after posting its card.
    fn native_closed<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()> {
        self.cancel_ask(id)
    }

    /// Withdraw every ask still waiting as the turn stops: each resolves as a rejection or
    /// dismissal, as `cancel_ask`'s.
    fn cancel_asks(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

pub trait TurnSink: AskSink {
    fn event(&self, event: EventEnvelope) -> AdapterCall<'_, ()>;

    /// Replace the vendor object and persist it before acknowledging. Removing
    /// a key here also removes it from disk, for example after clearing a
    /// native conversation.
    fn save_state(&self, state: VendorState) -> AdapterCall<'_, ()>;

    /// Save a new native thread together with the fact that it has not seen
    /// any retained transcript yet. Recovery must never use the old cursor.
    fn save_fresh_state(&self, state: VendorState) -> AdapterCall<'_, ()> {
        self.save_state(state)
    }

    /// The prior conversation this agent hasn't seen; a fresh native thread sees none of it yet.
    fn handover<'a>(&'a self, _prompt: &'a str, _fresh: bool) -> AdapterCall<'a, Handover> {
        Box::pin(async { Ok(Handover::default()) })
    }

    /// Commit the first prompt of this attempt, after preparation and just before
    /// recording the native turn and sending it. No cancellation after this point.
    fn sending(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    /// The native endpoint explicitly declined that prompt. Losing the reply
    /// alone is not a refusal: the agent might already have the message.
    fn refused(&self) {}

    fn custom_subagents(&self) -> AdapterCall<'_, crate::custom_subagents::Subagents> {
        Box::pin(async { Ok(Default::default()) })
    }

    fn subagent(
        &self,
        _task: crate::subagent::Task,
    ) -> AdapterCall<'_, crate::subagent::ChildTurn> {
        Box::pin(async { Err(std::io::ErrorKind::Unsupported.into()) })
    }

    fn resume_subagent<'a>(
        &'a self,
        _id: &'a str,
        _turn: String,
        _background: bool,
    ) -> AdapterCall<'a, crate::subagent::ChildTurn> {
        Box::pin(async { Err(std::io::ErrorKind::Unsupported.into()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_keeps_system_errors_out_of_the_conversation() {
        for kind in crate::accounts::AgentKind::ALL {
            for error in [
                io::ErrorKind::TimedOut.into(),
                io::ErrorKind::ConnectionRefused.into(),
                io::ErrorKind::BrokenPipe.into(),
                io::Error::from_raw_os_error(2),
                io::Error::other(io::Error::from(io::ErrorKind::NotConnected)),
            ] {
                let failure = TurnError::starting(kind.provider(), &error);
                assert_eq!(failure.message, format!("{} didn't start. Try again.", kind.display_name()));
            }
            let lost = TurnError::starting(kind.provider(), &io::ErrorKind::ConnectionAborted.into());
            assert_eq!(lost.kind, "agent-connection-lost");
            assert!(lost.message.contains(kind.display_name()));
            let account = io::Error::new(io::ErrorKind::PermissionDenied, "Sign in again.");
            assert_eq!(TurnError::starting(kind.provider(), &account).message, "Sign in again.");
        }
    }

    #[test]
    fn a_denial_is_capped_at_2000_chars_on_a_char_boundary_with_an_ellipsis() {
        let plain = "a".repeat(2000);
        assert_eq!(PermissionReply::denied(Some(plain.clone())).message, Some(plain));

        let long = PermissionReply::denied(Some("a".repeat(2500)));
        let words = long.words().unwrap();
        assert_eq!(words.chars().count(), 2000);
        assert!(words.ends_with('…'));
        assert!(words.starts_with(&"a".repeat(1999)));

        let accented = PermissionReply::denied(Some("é".repeat(2005)));
        let words = accented.words().unwrap();
        assert_eq!(words.chars().count(), 2000);
        assert_eq!(words, format!("{}…", "é".repeat(1999)));

        let blank = PermissionReply::denied(Some("   ".into()));
        assert_eq!(blank.message, None);

        let short = PermissionReply::denied(Some("  Lead: Not now.  ".into()));
        assert_eq!(short.message.as_deref(), Some("Lead: Not now."));
        assert_eq!(format!("{short:?}"), "Reject(14 chars)");
        assert!(!format!("{short:?}").contains("Not now"));
    }
}
