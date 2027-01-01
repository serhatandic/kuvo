//! The coding-agent sessions supplied by the resident's agent runtime: the
//! inventory the lists merge, and the actions the shared session routes take
//! on a conversation the coding agents keep.

use std::{collections::{BTreeMap, BTreeSet}, future::Future, io, pin::Pin, sync::Arc};

use serde_json::{Map, Value};
use tokio::sync::{broadcast, watch};

/// Saved account/model and the last turn's end, without discovering models or starting an agent.
pub struct PlanLimitContext {
    pub provider: String,
    pub model: String,
    pub ended_at: Option<u64>,
    pub bot: Option<String>,
    pub started_by: Option<String>,
    pub cap_lead: Option<Value>,
}

impl PlanLimitContext {
    pub fn from_header(header: &Map<String, Value>) -> Option<Self> {
        let model = header.get("model")?;
        Some(Self {
            provider: model["providerID"].as_str()?.to_owned(),
            model: model["id"].as_str()?.to_owned(),
            ended_at: header.get("time").and_then(|time| time["idle"].as_u64()),
            bot: header.get("metadata").and_then(|m| m.pointer("/kuvo/bot")).and_then(Value::as_str).map(str::to_owned),
            started_by: header.get("metadata").and_then(|m| m.pointer("/kuvo/startedBy")).and_then(Value::as_str).map(str::to_owned),
            cap_lead: header.get("metadata").and_then(|m| m.pointer("/kuvo/capLead")).filter(|v| v.is_object()).cloned(),
        })
    }
}

pub struct AgentSessionRow {
    pub header: Map<String, Value>,
    pub running: bool,
}

pub type AgentSessionRead<'a> =
    Pin<Box<dyn Future<Output = io::Result<Vec<AgentSessionRow>>> + Send + 'a>>;

/// A conversation as the session list reads it: its header shared, the same `Arc` for as long
/// as it's unchanged, so the list makes again only the rows whose headers changed (#5263).
pub struct AgentListedRow {
    pub header: Arc<Map<String, Value>>,
    pub running: bool,
}

pub type AgentListingRead<'a> =
    Pin<Box<dyn Future<Output = io::Result<Vec<AgentListedRow>>> + Send + 'a>>;

pub type AgentCall<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;
pub type MessageVisitor = Box<dyn FnMut(Value) + Send>;

pub use kuvo_store::message_scan::{MessageScan, Scanned};
/// Told whether conversations go as that's decided (`delete_idle`), before any of them is removed.
/// Dropped untold, they stay.
pub type AgentDecided = Box<dyn FnOnce(bool) + Send + Sync>;

/// Asked by the agents' own line before it starts its next message by itself after a turn. True:
/// it waits for the box's answer (`AgentSessionSource::go_on`). It answers at once.
pub type LineGate = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Whether a part of a group chat's work that waits (its conversation, `metadata.kuvo`) may begin
/// now. False: it waits until the line is looked at again (`AgentSessionSource::look_again`), and
/// the rest goes on. It answers at once.
pub type PartGate = Arc<dyn Fn(&str, &Value) -> bool + Send + Sync>;

/// A client's change to a conversation's header.
#[derive(Debug, Default)]
pub struct AgentSessionPatch {
    pub title: Option<String>,
    pub permissions: Option<Value>,
    pub metadata: Option<Map<String, Value>>,
}

/// A new conversation for a coding agent, as a client's start asks for it.
#[derive(Debug)]
pub struct NewAgentSession {
    pub id: String,
    pub directory: String,
    pub agent: Option<String>,
    pub model: Value,
    pub title: Option<String>,
    pub permissions: Option<Value>,
    pub metadata: Map<String, Value>,
}

/// A message for a coding agent's conversation.
#[derive(Debug)]
pub struct AgentPrompt {
    pub id: String,
    pub text: String,
    pub metadata: Option<Map<String, Value>>,
}

/// A message for a coding agent's line, as the box's queue hands it over.
#[derive(Debug)]
pub struct AgentLinePrompt {
    pub id: String,
    pub text: String,
    pub files: Vec<Value>,
    /// After the turn under way, rather than into it.
    pub queue: bool,
    pub send_now: bool,
    pub metadata: Option<Map<String, Value>>,
}

/// A waiting message's new words and files, made for the revision it changes.
#[derive(Debug)]
pub struct AgentLineEdit {
    pub revision: u32,
    pub text: String,
    pub files: Vec<Value>,
    pub metadata: Option<Map<String, Value>>,
}

/// What became of an edit of a message in a coding agent's line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentEdit {
    /// Changed in its place, now at this revision.
    Changed(u32),
    Missing,
    /// Being handed to the agent, or Kuvo is checking whether it took it.
    Busy,
    /// Changed meanwhile: its revision now.
    Stale(u32),
}

/// What became of a message taken back from a coding agent's line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentTakeBack {
    Removed,
    Missing,
    /// Being handed to the agent, or Kuvo is checking whether it took it.
    Busy,
}

/// An event of a coding agent's conversation in the engine's words
/// (`session.inbox.enqueued`, `session.execution.succeeded`, ...), for the
/// box's queue to follow as it follows the engine's.
#[derive(Clone, Debug)]
pub struct AgentEvent {
    pub session: String,
    pub kind: &'static str,
    pub data: Value,
    /// A turn's end: its place in the turns' order, as noted in this computer's list of turns' ends
    /// before it was said (`TurnEnds`). Ends are said in that order.
    pub sequence: Option<u64>,
}

/// The turns' ends this computer noted, each conversation's last: what a listener that missed
/// some looks back at. Only this computer's: a number another wrote means nothing here.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TurnEnds {
    /// Every end from this place in the order on is here (older ones were let go of).
    pub reach: u64,
    /// Where each conversation's last turn ended in the order, among those here.
    pub last: BTreeMap<String, u64>,
}

impl TurnEnds {
    /// Whether every end after `heard` is here.
    pub fn reaches(&self, heard: u64) -> bool {
        heard.saturating_add(1) >= self.reach
    }

    /// Where `session`'s last turn ended in the order, if that's among those here.
    pub fn last(&self, session: &str) -> Option<u64> {
        self.last.get(session).copied()
    }
}

/// Reads the turns' ends as they are now.
pub type TurnEndsRead = Arc<dyn Fn() -> TurnEnds + Send + Sync>;

/// The coding agents' events, kept once for everyone who follows them: each listener hears every
/// event in order, or hears that it missed some (it fell behind, or the feed itself did), and
/// then reads again what it follows. Never a gap it isn't told of.
#[derive(Clone)]
pub struct AgentEventHub {
    /// (Held as each event is stamped and sent: they go in the order of their times.)
    feed: Arc<std::sync::Mutex<Feed>>,
    /// Every event said missed rather than heard (`KUVO_TEST_AGENT_EVENTS_UNHEARD`): a test of
    /// what each listener reads again when it falls behind.
    unheard: bool,
    /// The turns' ends noted where they're said (none: none are kept here).
    ends: Option<TurnEndsRead>,
    streamed: Streamed,
}

/// When each conversation last streamed a piece of text or thinking (ms). The feed leaves those
/// pieces out; this keeps only the time, nothing of what was said.
type Streamed = Arc<std::sync::Mutex<std::collections::HashMap<String, u64>>>;

/// How many conversations' stream times are kept before those an hour old are let go.
const STREAMED_KEPT: usize = 1024;

struct Feed {
    send: broadcast::Sender<Fed>,
    /// The last turn's end sent: a listener that starts now hears those after it.
    sequence: u64,
}

#[derive(Clone)]
enum Fed {
    /// An event, and when it was sent (ms).
    Event(u64, AgentEvent),
    Missed,
}

/// Why a listener heard no event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NotHeard {
    /// Some events went by unheard: what it follows is to be read again.
    Missed,
    /// No more are coming.
    Closed,
}

/// Until where a listener heard every event: those it missed came after.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HeardUntil {
    /// The last turn's end it heard in order (or that was sent before it began listening): any
    /// end noted later came after it (`AgentEvent::sequence`, `TurnEnds`).
    pub sequence: u64,
    /// When the last event it heard in order was sent (or it began listening), ms. (As sent to the
    /// feed: what they say was written a little before.)
    pub at: u64,
}

impl AgentEventHub {
    /// How many events wait for a listener that's behind, before it misses some.
    const KEPT: usize = 1024;

    pub fn new() -> Self {
        Self::after(0)
    }

    /// For turns' ends that come after `sequence` (the last said before it began): a listener that
    /// starts before any has heard those.
    pub fn after(sequence: u64) -> Self {
        Self {
            feed: Arc::new(std::sync::Mutex::new(Feed {
                send: broadcast::channel(Self::KEPT).0,
                sequence,
            })),
            unheard: std::env::var_os("KUVO_TEST_AGENT_EVENTS_UNHEARD").is_some_and(|set| set == "1"),
            ends: None,
            streamed: Streamed::default(),
        }
    }

    /// With the turns' ends noted before each is said, for a listener that missed some.
    pub fn with_ends(mut self, ends: TurnEndsRead) -> Self {
        self.ends = Some(ends);
        self
    }

    pub fn send(&self, event: AgentEvent) {
        let mut feed = self.feed.lock().expect("agent events");
        if let Some(sequence) = event.sequence {
            feed.sequence = feed.sequence.max(sequence);
        }
        let _ = feed.send.send(if self.unheard { Fed::Missed } else { Fed::Event(crate::disk::now(), event) });
    }

    /// `session` streamed a piece of text or thinking now, which isn't sent as an event.
    pub fn streamed(&self, session: &str) {
        let now = crate::disk::now();
        let mut streamed = self.streamed.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(at) = streamed.get_mut(session) {
            *at = now;
            return;
        }
        if streamed.len() >= STREAMED_KEPT {
            streamed.retain(|_, at| now.saturating_sub(*at) < 3_600_000);
            if streamed.len() >= STREAMED_KEPT {
                streamed.clear();
            }
        }
        streamed.insert(session.to_owned(), now);
    }

    /// Events that never reached the feed: everyone hears they missed some.
    pub fn missed(&self) {
        let _ = self.feed.lock().expect("agent events").send.send(Fed::Missed);
    }

    pub fn subscribe(&self) -> AgentEvents {
        let feed = self.feed.lock().expect("agent events");
        AgentEvents {
            feed: feed.send.subscribe(),
            heard: HeardUntil { sequence: feed.sequence, at: crate::disk::now() },
            ends: self.ends.clone(),
            streamed: self.streamed.clone(),
        }
    }
}

impl Default for AgentEventHub {
    fn default() -> Self {
        Self::new()
    }
}

/// One listener's place in the coding agents' events (`AgentEventHub`).
pub struct AgentEvents {
    feed: broadcast::Receiver<Fed>,
    heard: HeardUntil,
    ends: Option<TurnEndsRead>,
    streamed: Streamed,
}

impl AgentEvents {
    /// The next event; or that some were missed, after which it goes on from the oldest event
    /// still kept.
    pub async fn recv(&mut self) -> Result<AgentEvent, NotHeard> {
        match self.feed.recv().await {
            Ok(Fed::Event(at, event)) => {
                self.heard.at = at;
                if let Some(sequence) = event.sequence {
                    self.heard.sequence = self.heard.sequence.max(sequence);
                }
                Ok(event)
            }
            Ok(Fed::Missed) | Err(broadcast::error::RecvError::Lagged(_)) => Err(NotHeard::Missed),
            Err(broadcast::error::RecvError::Closed) => Err(NotHeard::Closed),
        }
    }

    /// Until where it heard every event: those it missed came after.
    pub fn heard_until(&self) -> HeardUntil {
        self.heard
    }

    /// When `session` last streamed a piece of text or thinking (ms), which comes as no event.
    pub fn streamed_at(&self, session: &str) -> Option<u64> {
        self.streamed.lock().unwrap_or_else(|error| error.into_inner()).get(session).copied()
    }

    /// The turns' ends noted by now, where they're kept: every one said so far is among them.
    pub fn turn_ends(&self) -> Option<TurnEnds> {
        self.ends.as_ref().map(|read| read())
    }
}

/// An ask waiting on you in a coding agent's conversation, as the waiting counts and the
/// Needs you list count it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AgentWaiting {
    /// As clients answer it.
    pub id: String,
    pub session: String,
    /// When it was first heard (ms).
    pub at: u64,
    pub ask: AgentAsk,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AgentAsk {
    /// To do `action` (`edit`, `bash`, ...) with these files.
    Permission { action: String, resources: Vec<String> },
    Question,
    /// The card stays up while the agent works. Its answer starts a message.
    PostedQuestion,
}

/// What a turn under way does before it goes on on the model its session was put on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchWaits {
    /// The step it's at.
    Step,
    /// The user's answer to what it asks.
    Answer,
    /// The summary its agent makes.
    Summary,
    /// This many subagents.
    Subagents(usize),
    /// What it left running, which would end with its turn.
    LeftRunning,
    /// All of it: only the next turn is on that model.
    Turn,
    /// Nothing: it runs on that model.
    Nothing,
}

pub trait AgentSessionSource: Send + Sync {
    fn inventory(&self) -> AgentSessionRead<'_>;

    /// OpenCode native identities owned by the computer, for the released raw API.
    fn native_opencode_ids(&self) -> AgentCall<'_, BTreeSet<String>> {
        Box::pin(async { Ok(BTreeSet::new()) })
    }

    /// Whether `id` is one of `native_opencode_ids`, where a request names only it.
    fn owns_native_opencode<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.native_opencode_ids().await?.contains(id)) })
    }

    /// The inventory for the session list: the same rows, their headers shared rather than
    /// copied (`AgentListedRow`).
    fn listing(&self) -> AgentListingRead<'_> {
        Box::pin(async move {
            Ok(self
                .inventory()
                .await?
                .into_iter()
                .map(|row| AgentListedRow { header: Arc::new(row.header), running: row.running })
                .collect())
        })
    }

    /// A removal needs authoritative run state, including turns still in a holder.
    fn worktree_inventory(&self) -> AgentSessionRead<'_> { self.inventory() }

    /// Adopt an older conversation before the short archive commit barrier.
    fn prepare_archive<'a>(&'a self, _id: &'a str) -> AgentCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Commit an archive only while the native prompt admission actor still sees it idle.
    fn archive_idle<'a>(&'a self, _id: &'a str, _activity: u64, _descendants: BTreeSet<String>,
        _patch: AgentSessionPatch, _external_waiting: Arc<dyn Fn() -> bool + Send + Sync>) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async { Ok(None) })
    }

    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        None
    }

    /// A complete turn snapshot, after the native runtime has recovered its holders.
    fn active_turns(&self) -> AgentCall<'_, BTreeSet<String>> {
        Box::pin(async move {
            let running = self.running_changes().ok_or_else(|| std::io::Error::other("The coding agents aren't running."))?;
            let active = (**running.borrow()).clone();
            Ok(active)
        })
    }

    /// The asks waiting in its conversations, as they change.
    fn waiting(&self) -> Option<watch::Receiver<Arc<Vec<AgentWaiting>>>> {
        None
    }

    /// Check the source before discarding state a pending question might still need.
    fn waiting_in(&self, session: &str) -> bool {
        self.waiting().is_some_and(|asks| asks.borrow().iter().any(|ask| ask.session == session))
    }

    /// A tool can reach the relay before the agent has projected its call.
    /// Listen to durable transcript writes, not the tool's claimed metadata.
    fn message_changes(&self) -> Option<watch::Receiver<u64>> {
        None
    }

    /// Whether a record belongs to OpenCode, whose MCP relay uses one server key.
    fn is_engine_tool_session(&self, _record: &Value) -> bool {
        false
    }

    /// Ask using the root conversation's current live permission policy.
    fn approve_queue_tool<'a>(
        &'a self,
        _session: &'a str,
        _caller: &'a str,
        _name: &'a str,
        _writing: bool,
        _call: Option<&'a str>,
        _ask: Option<&'a str>,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Ask about one of Kuvo's tools run through call_tool, as a direct call to it is asked:
    /// the root conversation's live policy for `kuvo_<name>`, shown on its step `call`.
    fn approve_own_tool<'a>(
        &'a self,
        _session: &'a str,
        _caller: &'a str,
        _name: &'a str,
        _call: Option<&'a str>,
        _ask: Option<&'a str>,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Ask about a named resource on the active conversation.
    fn approve_resource<'a>(
        &'a self,
        session: &'a str,
        caller: &'a str,
        action: &'a str,
        names: Vec<String>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        let _ = (session, caller, action, names, cancel);
        Box::pin(async { Ok(false) })
    }

    /// Ask about a shell command one of Kuvo's own tools runs for the conversation (`command`),
    /// by the conversation's live policy for `shell`, shown on its step `call`; `folder` is shown
    /// on the card when the command runs somewhere else, and `outside` is the folder rule to
    /// ask about when it lies outside the conversation's folder.
    fn approve_command<'a>(
        &'a self,
        _session: &'a str,
        _caller: &'a str,
        _command: &'a str,
        _folder: Option<&'a str>,
        _outside: Option<&'a str>,
        _call: Option<&'a str>,
        _ask: Option<&'a str>,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// The conversation as clients read it, or `None` when the coding agents
    /// don't keep it.
    fn session<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async { Ok(None) })
    }

    /// The saved plan context for a stopped queue. Implementations should not discover models.
    fn plan_limit_context<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<PlanLimitContext>> {
        Box::pin(async move {
            Ok(self.session(id).await?.as_ref().and_then(PlanLimitContext::from_header))
        })
    }

    /// Whether this conversation's agent allows it to work in another project here.
    fn can_move_project(&self, _header: &Map<String, Value>) -> bool {
        false
    }

    /// Move the saved conversation to a project here, without changing its ID or transcript.
    fn recover_project<'a>(&'a self,_id:&'a str,_from:&'a str,_to:&'a str)->AgentCall<'a,()>{
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    fn move_project<'a>(
        &'a self,
        _id: &'a str,
        _directory: &'a str,
        _folders: Vec<String>,
    ) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// COMPAT(2027-03-11): A move explicitly takes a legacy conversation into the resident store before packing it.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    fn prepare_move<'a>(&'a self, _id: &'a str) -> AgentCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// Change its header. Answers the header as saved, or `None` when it's gone.
    fn update<'a>(
        &'a self,
        _id: &'a str,
        _patch: AgentSessionPatch,
    ) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Read up to `idle` (ms; none: where its last turn ended), on every client, as a client
    /// does as it shows it (`time.viewed`, never moved back). `None` when it isn't here;
    /// `Some(false)` when there was nothing new.
    fn view<'a>(&'a self, _id: &'a str, _idle: Option<u64>) -> AgentCall<'a, Option<bool>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Stop its turn and remove it. False when it wasn't here.
    fn delete<'a>(&'a self, _id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    fn menu_work<'a>(&'a self, _id: &'a str) -> AgentCall<'a, kuvo_protocol::session_menu::Work> {
        Box::pin(async { Ok(Default::default()) })
    }

    /// Recheck every conversation at admission, then stop even a turn that won't finish.
    fn delete_menu<'a>(&'a self, _id: &'a str, _read: BTreeMap<String, kuvo_protocol::session_menu::Read>,
        _decided: AgentDecided) -> AgentCall<'a, Option<BTreeSet<String>>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Remove it and its side chats only if nothing of theirs goes on or waits, `sides` are all of
    /// them, and each was last changed when it says (`updated` its own): decided for all of them
    /// in one step where messages are let in, and told to `decided`. Those that went; none when
    /// they stay, or it isn't here.
    fn delete_idle<'a>(&'a self, _id: &'a str, _updated: Option<u64>, _sides: BTreeMap<String, Option<u64>>,
        _decided: AgentDecided) -> AgentCall<'a, Option<BTreeSet<String>>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Confirm the conversation is absent, including any pending storage barrier.
    fn confirm_deleted<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.session(id).await?.is_none()) })
    }

    /// Retire the local conversation after a move, preserving its native conversation for
    /// the move's rollback window. The move's own journal expires those files later.
    fn retire_moved<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        self.delete(id)
    }

    /// Make a conversation. `InvalidInput` names a model no agent here runs.
    fn create(&self, _new: NewAgentSession) -> AgentCall<'_, Map<String, Value>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Make the initial guide conversation, with its prewritten assistant greeting and no
    /// model if the user has not connected one. Only the resident's setup path calls this.
    fn create_primary<'a>(&'a self, _new: NewAgentSession, _greeting: &'a str) -> AgentCall<'a, Map<String, Value>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Make a conversation that already holds `rows` (a past chat brought over from another
    /// app, as the transcript stores messages), with no turn started. Its agent is handed what
    /// it hasn't seen of it on its next turn.
    fn create_with_history(&self, _new: NewAgentSession, _rows: Vec<Value>) -> AgentCall<'_, Map<String, Value>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Give the conversation a message, starting its turn.
    fn prompt<'a>(&'a self, _id: &'a str, _prompt: AgentPrompt) -> AgentCall<'a, ()> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// A message from Kuvo itself (a new bot's first, its greeting), steered into its turn,
    /// shown as `description`.
    fn synthetic<'a>(
        &'a self,
        _id: &'a str,
        _text: String,
        _description: Option<String>,
    ) -> AgentCall<'a, ()> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// One of Kuvo's instructions for the conversation (`kuvo.bot`, what a bot is), as its
    /// agent is told them: set, or taken away (`None`). False when it isn't here.
    fn set_instruction<'a>(
        &'a self,
        _id: &'a str,
        _key: &'a str,
        _text: Option<String>,
    ) -> AgentCall<'a, bool> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Kuvo's instructions for the conversation, by key; `None` when it isn't here.
    fn instructions<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// The conversation given `model` for its next turn, where it names none yet. False when it
    /// isn't here.
    fn select_model<'a>(&'a self, _id: &'a str, _model: Value) -> AgentCall<'a, bool> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// The conversation put on `model`: a turn under way goes on there once the step it's at is
    /// done. `said`: a line it shows of who did, where it wasn't its person. Whether it's here, and
    /// what its turn does first (none with no turn under way).
    fn switch_model<'a>(&'a self, _id: &'a str, _model: Value, _said: Option<String>) -> AgentCall<'a, Option<Option<SwitchWaits>>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// What waits in the conversation's line, as the engine lists its inbox,
    /// or `None` when the coding agents don't keep it.
    fn line<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(None) })
    }

    /// Put a message in the conversation's line.
    fn put_in_line<'a>(&'a self, _id: &'a str, _prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Confirm a message is durably owned by this conversation's line or transcript.
    fn confirm_line<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            if self.line(id).await?.is_some_and(|line| line.iter().any(|item| item["id"].as_str() == Some(message))) {
                return Ok(true);
            }
            self.has_message(id, message).await
        })
    }

    /// Steer or queue a waiting message.
    fn set_delivery<'a>(&'a self, _id: &'a str, _item: &'a str, _queue: bool) -> AgentCall<'a, ()> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Deliver a waiting message at the next step where the agent supports
    /// steering, otherwise after its turn. Never interrupt a running tool. Whether it begins a
    /// turn: false where one is under way that goes on, true too while a stopped one still ends.
    fn advance_line<'a>(&'a self, id: &'a str, item: &'a str, now: bool, _retry: bool) -> AgentCall<'a, bool> {
        Box::pin(async move { self.set_delivery(id, item, false).await.map(|()| now) })
    }

    /// Only the owner of the command wait can act on its offer.
    fn stop_and_send<'a>(&'a self, _id: &'a str, _item: &'a str, _offer: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// What the agents' line asks before it goes on by itself after a turn (`LineGate`).
    fn use_line_gate(&self, _gate: LineGate) {}

    /// Which parts of a group chat's work may begin (`PartGate`): none until it's attached.
    fn use_part_gate(&self, _gate: PartGate) {}

    /// A part that may not begin may now: the line of that conversation, or of all, goes on.
    fn look_again<'a>(&'a self, _id: Option<&'a str>) -> AgentCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }

    /// When a message that waits in the conversation's line came, in ms, when known.
    fn waiting_since<'a>(&'a self, _id: &'a str, _message: &'a str) -> AgentCall<'a, Option<u64>> {
        Box::pin(async { Ok(None) })
    }

    /// Where each turn enters its folder before it starts, and is until it ends.
    fn use_folders(&self, _folders: kuvo_store::folders::Folders) {}

    /// The answer to a line that asked: its next message goes (`goes`), or waits. False if it
    /// doesn't wait for one (any more).
    fn go_on<'a>(&'a self, _id: &'a str, _goes: bool) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Take a waiting message back.
    fn take_back<'a>(&'a self, _id: &'a str, _item: &'a str) -> AgentCall<'a, AgentTakeBack> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Change a waiting message in its place, from the revision the edit was made for.
    fn edit_waiting<'a>(
        &'a self,
        _id: &'a str,
        _item: &'a str,
        _edit: AgentLineEdit,
    ) -> AgentCall<'a, AgentEdit> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Hold a waiting message while it's open for editing (`queue.edit`), or let it go again.
    fn edit_hold<'a>(&'a self, _id: &'a str, _item: &'a str, _hold: bool) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Renew the open edit's lease on a waiting message: false once it isn't held.
    fn renew_edit<'a>(&'a self, _id: &'a str, _item: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Stop the turn under way; `resume` starts what you steered next. True
    /// when a turn was under way.
    fn interrupt<'a>(&'a self, _id: &'a str, _resume: bool) -> AgentCall<'a, bool> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Stop the turn under way only if it's one of `turns`: one begun since goes on.
    fn interrupt_turns<'a>(&'a self, id: &'a str, _turns: Vec<String>) -> AgentCall<'a, bool> {
        self.interrupt(id, false)
    }

    /// The turn under way, one still starting too, by the id of what began it; none where it
    /// can't be said.
    fn current_turn<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }

    /// Whether this message can help settle the bot's own starting job.
    fn starting_job<'a>(&'a self, _id: &'a str, _message: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Whether the conversation's agent reads a message sent while it works at its next step, and
    /// not only once it finishes.
    fn takes_steers<'a>(&'a self, _id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(true) })
    }

    /// Creation time of a transcript row in milliseconds, when known.
    fn message_created<'a>(&'a self, _id: &'a str, _message: &'a str) -> AgentCall<'a, Option<u64>> {
        Box::pin(async { Ok(None) })
    }

    /// Whether the conversation's transcript has this message.
    fn has_message<'a>(&'a self, _id: &'a str, _message: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// Keeps a line of Kuvo's own in the conversation without a turn for it, so its agent isn't
    /// woken. Without metadata it's a plain system line. With metadata it's a
    /// synthetic record. Told again under the same `message`, it's kept once.
    fn keep_line<'a>(
        &'a self,
        _id: &'a str,
        _message: &'a str,
        _text: String,
        _metadata: Option<Value>,
    ) -> AgentCall<'a, bool> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// One of Kuvo's marks on a row of the conversation (`metadata.kuvo.<key>`), told to its
    /// clients. False when it has no such row.
    fn mark_row<'a>(
        &'a self,
        _id: &'a str,
        _row: &'a str,
        _key: &'a str,
        _mark: Value,
    ) -> AgentCall<'a, bool> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// The transcript row named by a live event, wherever the writer has reached.
    fn message<'a>(&'a self, _id: &'a str, _message: &'a str) -> AgentCall<'a, Option<Value>> {
        Box::pin(async { Ok(None) })
    }

    /// The conversation's last `limit` transcript rows, newest first.
    fn recent<'a>(&'a self, _id: &'a str, _limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Up to `limit` transcript rows after `message`, oldest first; none while it has no such
    /// message.
    fn after<'a>(&'a self, _id: &'a str, _message: &'a str, _limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    /// Up to `limit` transcript rows before `message`, newest first; `None` where its rows can't
    /// be read a page at a time (its whole transcript is read instead).
    fn before<'a>(&'a self, _id: &'a str, _message: &'a str, _limit: u32) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(None) })
    }

    /// Another number after each change to rows saved earlier in the conversation (not its turn going
    /// on): what was counted from them is good while this is what it was before they were read. `None` where
    /// it can't be said now: nothing counted is then kept.
    fn rewrites(&self, _id: &str) -> Option<u64> {
        None
    }

    /// The conversation's whole transcript, oldest first; `None` for one not here. One of
    /// OpenCode's older ones not yet opened is read where OpenCode keeps it, never taken in.
    fn transcript<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(None) })
    }

    /// Its transcript, oldest first, one message at a time: a long one needn't be in memory whole.
    /// `quiet`: nobody waits for it, so it yields to other work. `None` for one not here.
    fn visit_messages<'a>(&'a self, id: &'a str, _quiet: bool, mut visit: MessageVisitor) -> AgentCall<'a, Option<()>> {
        Box::pin(async move { Ok(self.transcript(id).await?.map(|messages| messages.into_iter().for_each(&mut visit))) })
    }

    /// Has `scan` read its transcript, as `scanned` says. `None` for one not here.
    fn scan_messages<'a>(&'a self, _id: &'a str, _scanned: Scanned, _scan: Arc<dyn MessageScan>) -> AgentCall<'a, Option<()>> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// The conversations' line and turn events, in the engine's words.
    fn events(&self) -> Option<AgentEvents> {
        None
    }

    /// Each saved change to a conversation's line: what a queue lists of it is read again.
    fn line_changes(&self) -> Option<watch::Receiver<u64>> {
        None
    }

    /// What the conversation asks now, as clients read it: its permissions and its questions.
    fn asks<'a>(&'a self, _id: &'a str) -> AgentCall<'a, (Vec<Value>, Vec<Value>)> {
        Box::pin(async { Ok((Vec::new(), Vec::new())) })
    }

    /// The conversations that ask something now; none where only `asks` of each can say.
    fn asking(&self) -> AgentCall<'_, Option<BTreeSet<String>>> {
        Box::pin(async { Ok(None) })
    }

    /// Its ask `ask` answered with `body`: a permission's `decision` (`once`, `always`,
    /// `reject`), a question's `answer`.
    fn answer_ask<'a>(&'a self, _id: &'a str, _ask: &'a str, _body: Value) -> AgentCall<'a, ()> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// The conversation summarized: now (`compacting`), or once its turn ends (`waiting`).
    fn compact<'a>(&'a self, _id: &'a str) -> AgentCall<'a, &'static str> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }

    /// Stop what the conversation left running besides its turn: the commands its agent left
    /// running. False for one not here.
    fn stop_background<'a>(&'a self, _id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }

    /// What the conversation left running besides its turn, as `run/work/background/` keeps
    /// it (`commands`, `subagents`, `tasks`); none for nothing.
    fn left_running<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<Value>> {
        Box::pin(async { Ok(None) })
    }

    /// As `left_running`, for every conversation that left something, read at once.
    fn all_left_running(&self) -> AgentCall<'_, BTreeMap<String, Value>> {
        Box::pin(async {
            let mut all = BTreeMap::new();
            for row in self.listing().await? {
                if let Some(id) = row.header.get("id").and_then(Value::as_str)
                    && let Some(left) = self.left_running(id).await?
                {
                    all.insert(id.to_owned(), left);
                }
            }
            Ok(all)
        })
    }

    /// Whether something the conversation left running ended, and its agent is still to go on with
    /// it in a turn of its own.
    fn completion_waits(&self, _id: &str) -> bool {
        false
    }

    /// Told as what any conversation left running changes.
    fn left_running_changes(&self) -> Option<watch::Receiver<u64>> {
        None
    }

    /// Stop a turn that waits on an approval or a question. True when one did.
    fn stop_if_waiting<'a>(&'a self, _id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
    }
}

/// The coding agents' conversations, attached once and seen by every handle to the engine.
#[derive(Clone, Default)]
pub(crate) struct Attached(Arc<std::sync::OnceLock<Arc<dyn AgentSessionSource>>>);

impl Attached {
    pub(crate) fn get(&self) -> Option<&Arc<dyn AgentSessionSource>> {
        self.0.get()
    }
}

impl crate::Engine {
    pub fn with_agent_sessions(self, source: Arc<dyn AgentSessionSource>) -> Self {
        let events = source.events();
        let lines = source.line_changes();
        source.use_folders(self.folders.clone());
        let _ = self.agent_sessions.0.set(source.clone());
        if let Some(events) = events {
            let (ask, asks) = tokio::sync::mpsc::unbounded_channel();
            if let Some(models) = &self.agent_models {
                // (The source keeps this, and the engine keeps the source: it holds neither.)
                let models = Arc::downgrade(models);
                source.use_line_gate(Arc::new(move |session: &str| {
                    // Sign-in can end while a message is waiting behind a turn.
                    models.upgrade().is_some()
                        && ask.send(session.to_owned()).is_ok()
                }));
            }
            crate::queue::follow_agents(self.clone(), events, lines, asks);
            if let Some(events) = source.events() {
                self.activities.follow(&source, events);
            }
        }
        self
    }

    /// The resident's coding-agent session port, shared by its group seats.
    pub fn agent_source(&self) -> Option<Arc<dyn AgentSessionSource>> {
        self.agent_sessions.get().cloned()
    }

    /// Whether a conversation on this computer is archived; none for one that isn't here. (One
    /// that can't be read now isn't taken for gone.)
    pub(crate) async fn archived_here(&self, id: &str) -> Option<bool> {
        match self.agent_session(id).await {
            Ok(found) => found.map(|(_, header)| {
                serde_json::from_value::<crate::sessions::Session>(Value::Object(header)).is_ok_and(|session| session.archived())
            }),
            Err(_) => Some(false),
        }
    }

    /// The coding agents' conversations' events, in the engine's words, where they keep any.
    pub fn agent_events(&self) -> Option<AgentEvents> {
        self.agent_sessions.get()?.events()
    }

    /// Whether a real coding-agent turn is running, without waiting for a
    /// published session list to catch up.
    pub fn session_running(&self, session: &str) -> bool {
        self.running_sessions().contains(session)
    }

    /// The live coding-agent turns on this computer, as the runtime has them.
    pub fn running_sessions(&self) -> Arc<BTreeSet<String>> {
        self.agent_sessions.get()
            .and_then(|source| source.running_changes())
            .map(|running| running.borrow().clone())
            .unwrap_or_default()
    }

    /// The conversation's own Work Queue choice, including your instructions
    /// for it or its bot. Unreadable conversations don't make automatic writes.
    pub async fn queue_session_enabled(&self, session: &str) -> bool {
        use kuvo_store::queue_session::{self, KEY};
        let Some(source) = self.agent_source() else { return false; };
        let Ok(Some(entries)) = source.instructions(session).await else { return false; };
        !entries.contains_key(KEY)
            && entries.values().filter_map(Value::as_str)
                .all(|text| queue_session::choice(text) != Some(false))
            && queue_session::choice(&kuvo_store::your_instructions::read(&self.home)) != Some(false)
    }

    /// Remember what the user asked this conversation to do with the Work Queue.
    pub async fn set_queue_session_enabled(&self, session: &str, enabled: bool) -> io::Result<bool> {
        let Some(source) = self.agent_source() else { return Ok(false); };
        source.set_instruction(
            session,
            kuvo_store::queue_session::KEY,
            (!enabled).then(|| kuvo_store::queue_session::DISABLED.to_owned()),
        ).await
    }

    /// Whether the coding agents' conversation is out of its turn, waiting `wait` at most for it
    /// to be: true for one that isn't theirs.
    pub async fn agent_turn_ended(&self, id: &str, wait: std::time::Duration) -> bool {
        let Some(mut running) = self
            .agent_sessions
            .get()
            .and_then(|source| source.running_changes())
        else {
            return true;
        };
        let ended = running.wait_for(|running| !running.contains(id));
        tokio::time::timeout(wait, ended)
            .await
            .is_ok_and(|ended| ended.is_ok())
    }

    /// The coding agents' conversation `id`, or `None` for the engine's.
    pub(crate) async fn agent_session(
        &self,
        id: &str,
    ) -> Result<Option<(Arc<dyn AgentSessionSource>, Map<String, Value>)>, kuvo_server::Refusal>
    {
        let Some(source) = self.agent_sessions.get().cloned() else {
            return Ok(None);
        };
        match source.session(id).await {
            Ok(Some(header)) => Ok(Some((source, header))),
            Ok(None) => Ok(None),
            Err(error) => {
                eprintln!("Kuvo could not read the coding-agent session {id}: {error}");
                Err(kuvo_server::Refusal::new(
                    http::StatusCode::SERVICE_UNAVAILABLE,
                    "The coding agents on this computer aren't answering. Try again in a moment.",
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoConversations;

    impl AgentSessionSource for NoConversations {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[tokio::test]
    async fn a_handle_taken_before_the_agents_attach_has_them() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        // (As the box starts: the peers take theirs before the coding agents are attached.)
        let earlier = engine.clone();
        let _attached = engine.with_agent_sessions(Arc::new(NoConversations));
        assert!(earlier.agent_source().is_some());
    }

    /// Keeps the gate it's given, as the agents' line does.
    struct Gated {
        hub: std::sync::Mutex<Option<AgentEventHub>>,
        gate: std::sync::OnceLock<LineGate>,
        answered: tokio::sync::Notify,
        lines: watch::Sender<u64>,
    }

    impl AgentSessionSource for Gated {
        fn inventory(&self) -> AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn events(&self) -> Option<AgentEvents> {
            self.hub.lock().unwrap().as_ref().map(AgentEventHub::subscribe)
        }

        fn use_line_gate(&self, gate: LineGate) {
            let _ = self.gate.set(gate);
        }

        fn line_changes(&self) -> Option<watch::Receiver<u64>> {
            Some(self.lines.subscribe())
        }

        fn go_on<'a>(&'a self, id: &'a str, _goes: bool) -> AgentCall<'a, bool> {
            Box::pin(async move {
                assert_eq!(id, "ses_asks");
                self.answered.notify_one();
                Ok(true)
            })
        }
    }

    struct Capped;

    impl crate::AgentModelSource for Capped {
        fn catalog(&self, _: bool) -> crate::CatalogRead<'_, crate::AgentCatalog> {
            Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
        }

        fn session_folder<'a>(&'a self, _: &'a str) -> crate::CatalogRead<'a, Option<String>> {
            Box::pin(async { Ok(None) })
        }

        fn has_plan_caps(&self) -> bool {
            true
        }
    }

    // The engine keeps the source, and the source the gate: a gate that kept the engine would keep
    // all three for good.
    #[tokio::test]
    async fn the_gate_a_line_keeps_doesnt_keep_the_engine() {
        let home = tempfile::tempdir().unwrap();
        let source = Arc::new(Gated {
            hub: std::sync::Mutex::new(Some(AgentEventHub::new())),
            gate: std::sync::OnceLock::new(),
            answered: tokio::sync::Notify::new(),
            lines: watch::channel(0).0,
        });
        let engine = crate::Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_model_source(Arc::new(Capped))
            .with_agent_sessions(source.clone());
        let gate = source.gate.get().unwrap().clone();
        assert!(gate("ses_asks"), "the box answers while it runs");
        // The initial queue scan and the answer both own the engine legitimately. Finish the
        // request before closing the feed, then wait for the follower to drop its receiver.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            source.answered.notified().await;
            source.hub.lock().unwrap().take();
            source.lines.closed().await;
        })
        .await
        .expect("the line was answered and its follower stopped");
        let kept = Arc::downgrade(&source);
        drop((source, engine));
        assert!(kept.upgrade().is_none(), "the gate kept the engine");
        assert!(!gate("ses_asks"), "a stopped box cannot answer");
    }

    fn said(n: usize) -> AgentEvent {
        AgentEvent { session: format!("ses_{n}"), kind: "session.execution.succeeded", data: Value::Null, sequence: None }
    }

    // A listener that falls behind the feed is told it missed some, then hears on from the oldest
    // still kept; one the feed itself fell behind for is told too. Never a gap it isn't told of.
    #[tokio::test]
    async fn a_listener_behind_the_feed_is_told_it_missed_events() {
        let hub = AgentEventHub::new();
        let mut behind = hub.subscribe();
        for n in 0..AgentEventHub::KEPT + 5 {
            hub.send(said(n));
        }
        assert_eq!(behind.recv().await.err(), Some(NotHeard::Missed));
        assert_eq!(behind.recv().await.unwrap().session, "ses_5");
        let mut keeping_up = hub.subscribe();
        hub.missed();
        hub.send(said(0));
        assert_eq!(keeping_up.recv().await.err(), Some(NotHeard::Missed));
        assert_eq!(keeping_up.recv().await.unwrap().session, "ses_0");
        drop(hub);
        let mut rest = 0;
        while keeping_up.recv().await.is_ok() {
            rest += 1;
        }
        assert_eq!(rest, 0);
    }

    // Told it missed some, a listener knows until when it heard everything: when the last event it
    // heard in order was sent, not later (what it missed came after that).
    #[tokio::test]
    async fn a_listener_that_missed_events_knows_until_when_it_heard_them_all() {
        let hub = AgentEventHub::new();
        let mut listener = hub.subscribe();
        let first = crate::disk::now();
        hub.send(said(0));
        assert_eq!(listener.recv().await.unwrap().session, "ses_0");
        let heard = listener.heard_until().at;
        assert!(heard >= first, "{heard} before {first}");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let gap = crate::disk::now();
        for n in 1..AgentEventHub::KEPT + 5 {
            hub.send(said(n));
        }
        assert_eq!(listener.recv().await.err(), Some(NotHeard::Missed));
        assert_eq!(listener.heard_until().at, heard, "moved past what it missed");
        assert!(listener.heard_until().at < gap);
    }

    fn ended(n: u64) -> AgentEvent {
        AgentEvent { sequence: Some(n), ..said(n as usize) }
    }

    // Turns' ends are said in their order: a listener that missed some heard every end up to the
    // last it heard in order, and one that starts listening has heard those sent before it.
    #[tokio::test]
    async fn a_listener_knows_the_last_turns_end_it_heard_in_order() {
        let hub = AgentEventHub::new();
        let mut listener = hub.subscribe();
        assert_eq!(listener.heard_until().sequence, 0);
        hub.send(ended(7));
        hub.send(said(0));
        assert_eq!(listener.recv().await.unwrap().sequence, Some(7));
        assert_eq!(listener.recv().await.unwrap().sequence, None);
        assert_eq!(listener.heard_until().sequence, 7, "an event that isn't an end leaves it");
        for n in 8..AgentEventHub::KEPT as u64 + 20 {
            hub.send(ended(n));
        }
        assert_eq!(listener.recv().await.err(), Some(NotHeard::Missed));
        assert_eq!(listener.heard_until().sequence, 7, "moved past what it missed");
        assert_eq!(hub.subscribe().heard_until().sequence, AgentEventHub::KEPT as u64 + 19);
        assert_eq!(AgentEventHub::after(40).subscribe().heard_until().sequence, 40, "said before it began");
    }
}
