//! The resident's live coding-agent sessions: their turns, and the line of
//! messages waiting for each.

use crate::{
    accounts::Provider,
    inbox::{Delivery, InboxEvent, Input},
    live_asks::{Ask, AskKey, LiveAsks, Reply as AskReply},
    permissions::{
        Allowance, ConfigLocation, Policy, covers, remember,
        turn::{Settings, TurnRules},
    },
    resident::ResidentAgents,
    runtime::AdoptedTurn,
    session::{Again, Decision, Outcome, PermissionMode, PermissionReply, Prompt, Thread, TurnInput, TurnKind},
    session_store::SessionStore,
    turn_projection::{Projection, record_failed_start},
    turn_runtime::RunningTurn,
    turn_sink::ResidentSink,
};
use kuvo_protocol::session_menu;
use kuvo_os::timer_fires::{self, Timer};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::{self, ErrorKind},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinSet,
    time::Instant,
};

mod line;
mod person;
mod routine;
pub(crate) use routine::small_model;
mod update;

pub use update::{HandedRetry, HandedTurn, Handover, NoticeRequests, Update};
pub use crate::turn_runtime::SwitchWaits;
pub use line::Switched;

/// What a message to a conversation still on the retired Grok agent is told.
const RETIRED: &str =
    "Kuvo no longer runs Grok’s command line. Choose another model to go on with this conversation.";

/// The owner supplies the same name directory as a normal send. Keep the
/// derived data outside the edit receipt, which records the caller's input.
pub type EditNameLookup = Arc<dyn Fn(&str, &[(Value, String)]) -> (Vec<Value>, String) + Send + Sync>;

type Reply<T> = oneshot::Sender<io::Result<T>>;
/// Told whether conversations are retired, in the step that decides it (`SessionRuns::delete_idle`).
type Decided = Box<dyn FnOnce(bool) + Send + Sync>;

/// A summary asked for: under way now, or once the turn under way ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Compacting {
    Now,
    Waiting,
}

impl Compacting {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Now => "compacting",
            Self::Waiting => "waiting",
        }
    }
}

/// A waiting message's new words and files, made for the revision it changes.
#[derive(Debug)]
pub struct LineEdit {
    pub revision: u32,
    pub text: String,
    pub files: Vec<Value>,
    pub metadata: Option<serde_json::Map<String, Value>>,
}

/// What became of an edit of a waiting message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edited {
    /// Changed in its place, now at this revision.
    Changed(u32),
    /// It isn't waiting any more.
    Missing,
    /// It's being handed to the agent, or Kuvo is checking whether it took it.
    Busy,
    /// It was changed meanwhile: its revision now.
    Stale(u32),
}

/// What became of a message taken back from the line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cancelled {
    Removed,
    /// It isn't waiting any more.
    Missing,
    /// It's being handed to the agent, or Kuvo is checking whether it took it.
    Busy,
}

enum Command {
    /// The turn under way in a conversation, one still starting too.
    Turn { session: String, reply: Reply<Option<String>> },
    RentalBusy { reply: Reply<bool> },
    ActiveTurns { reply: Reply<BTreeSet<String>> },
    RentalRevoke { reply: Reply<Vec<String>> },
    MoveProject { session: String, arrival:Option<String>, directory: String, folders: Vec<String>, reply: Reply<Value> },
    ToolAskSink {
        session: String,
        child: Option<String>,
        reply: Reply<Option<Arc<dyn crate::session::AskSink>>>,
    },
    Retire {
        session: String,
        reply: Reply<(Option<Live>, bool)>,
    },
    RetireMenu {
        session: String,
        read: BTreeMap<String, session_menu::Read>,
        decided: Decided,
        reply: Reply<bool>,
    },
    /// `Retire`, for `session` and its side chats `sides` together, only if nothing of theirs
    /// goes on or waits, `sides` are all it has, and each was last changed when it says
    /// (`updated`: `session`). Whether they were, told to `decided` first.
    RetireIdle {
        session: String,
        updated: Option<u64>,
        sides: BTreeMap<String, Option<u64>>,
        held: BTreeSet<String>,
        decided: Decided,
        reply: Reply<Option<BTreeSet<String>>>,
    },
    Release {
        session: String,
    },
    Line(line::Request),
    Revert {
        session: String,
        message: Option<String>,
        reply: Reply<Value>,
    },
    EditResend {
        session: String,
        message: String,
        input: Box<Input>,
        names: EditNameLookup,
        reply: Reply<Value>,
    },
    /// A message handed to a turn: what its agent said.
    Steered(Box<line::Steered>),
    RetryAnswer { session: String, id: String, turn: String },
    ChildInputFinished {
        parent: String,
        id: String,
    },
    MoveTurn {
        session: String,
        turn: String,
        reply: Reply<Option<RunningTurn>>,
    },
    StepBoundary {
        session: String,
        turn: String,
    },
    /// A call of Kuvo's own began to wait for the person (`Service::waits_for_person`).
    WaitsForPerson { session: String },
    /// What follows a turn's end (`Service::after_end`), unless a later end's replaced it.
    AfterEnd { session: String, wait: u64 },
    /// An ask that was still open on restart has closed.
    AfterRestart { session: String },
    /// Uncertain handoffs are due to be looked at again (`Service::check_steers_soon`).
    CheckSteers { session: String },
    /// Uncertain handoffs looked at again.
    Reconciled {
        session: String,
        settled: line::Settled,
    },
    /// Its uncertain messages that wait for the person, while Kuvo asks its agent about any other.
    /// None where it asks about none.
    Unsettled {
        session: String,
        reply: Reply<Option<BTreeSet<String>>>,
    },
    /// Whether no turn can begin there now.
    TurnsAway {
        session: String,
        reply: Reply<bool>,
    },
    HandOver {
        held: BTreeSet<String>,
        reply: Reply<Handover>,
    },
    /// What waited for a conversation another writer held may go (`Service::handle`): `taken`,
    /// whether it was free just now (or kept, or couldn't be looked at).
    Free { session: String, wait: u64, taken: bool },
    /// A Stop, which stopped its turn at once: what it takes back from the line (Send Now, a
    /// card's answer), in its place among the conversation's commands (`Service::stop_now`).
    Stopped { session: String },
    /// Access to a rented computer ended: what was marked to go by itself in the line is let go of.
    Revoked { session: String },
    /// The first message steered goes now if nothing runs (`Service::wake`).
    Wake { session: String },
    BetweenTurns { session: String, waiting: std::sync::Weak<()> },
    RoutineAdmitted {
        session: String,
        input: Box<Input>,
    },
    RoutineRetracted {
        session: String,
        id: String,
    },
    RoutineDue { session: String, at: u64 },
    /// An open edit's lease ran out: let its message go as Esc would.
    EditLeaseDue { session: String, id: String, until: u64 },
    RoutineJudged { session: String, candidates: Vec<routine::Candidate>, wake: bool },
    /// What waits goes on, once a change to the conversation's files ended or a turn failed to
    /// start: or what follows an end that waited for it. `idle`: said idle if nothing starts.
    GoOn { session: String, idle: bool },
    /// A part that waits for the box's word may have it now, in that conversation or in any.
    LookAgain { session: Option<String> },
    /// A turn started: what was steered meanwhile goes into it (`Service::started_delivery`).
    Started { session: String },
    /// A turn failed to start: its message is kept or left, and what waits goes on.
    StartFailed { session: String },
}

/// What a command for a conversation needs before it goes (`Service::handle`).
#[derive(Clone, Copy, PartialEq)]
enum Needs {
    /// Its turn among the conversation's commands.
    Turn,
    /// Its turn, and the conversation free of other writers: it may change it where it runs.
    Free,
}

impl Command {
    /// The conversation whose commands this one goes in order with, if it's one's, and what it
    /// needs of it. (A tool's ask only reads what the actor holds: it never waits.)
    fn conversation(&self) -> Option<(&str, Needs)> {
        match self {
            // (Stopping background work goes at once: it doesn't change the conversation.)
            Self::Line(line::Request::StopBackground { .. }) => None,
            Self::Line(request) => Some((request.session(), Needs::Free)),
            Self::Steered(steered) => Some((steered.session(), Needs::Free)),
            Self::EditResend { session, .. }
            | Self::RetireIdle { session, .. }
            | Self::RetryAnswer { session, .. }
            | Self::MoveTurn { session, .. }
            | Self::StepBoundary { session, .. }
            | Self::WaitsForPerson { session }
            | Self::AfterEnd { session, .. }
            | Self::AfterRestart { session, .. }
            | Self::CheckSteers { session }
            | Self::Reconciled { session, .. }
            | Self::Unsettled { session, .. }
            | Self::TurnsAway { session, .. }
            | Self::Stopped { session }
            | Self::Revoked { session }
            | Self::Wake { session }
            | Self::BetweenTurns { session, .. }
            | Self::RoutineAdmitted { session, .. }
            | Self::RoutineRetracted { session, .. }
            | Self::RoutineDue { session, .. }
            | Self::EditLeaseDue { session, .. }
            | Self::RoutineJudged { session, .. }
            | Self::GoOn { session, .. }
            | Self::Started { session }
            | Self::StartFailed { session } => Some((session, Needs::Free)),
            Self::LookAgain { session } => Some((session.as_deref()?, Needs::Free)),
            Self::MoveProject { session, .. }
            | Self::RetireMenu { session, .. }
            | Self::Retire { session, .. }
            | Self::Release { session }
            | Self::Revert { session, .. } => Some((session, Needs::Turn)),
            Self::ChildInputFinished { parent, .. } => Some((parent, Needs::Turn)),
            // (Read from the actor's own state: no conversation's lock is waited for.)
            Self::Turn { .. }
            | Self::RentalBusy { .. }
            | Self::ActiveTurns { .. }
            | Self::RentalRevoke { .. }
            | Self::ToolAskSink { .. }
            | Self::HandOver { .. }
            | Self::Free { .. } => None,
        }
    }

    /// One someone waits on answered with `why`, its conversation kept from Kuvo; the rest given
    /// back, to go as they would (each waiting its second for the conversation, as every
    /// command once did).
    fn refused(self, why: impl Fn() -> io::Error) -> Option<Self> {
        match self {
            Self::Line(request) => {
                request.while_unavailable(why);
                None
            }
            Self::EditResend { reply, .. } => {
                let _ = reply.send(Err(why()));
                None
            }
            Self::RetireMenu { reply, .. } => {
                let _ = reply.send(Err(why()));
                None
            }
            Self::RetireIdle { reply, .. } => {
                let _ = reply.send(Err(why()));
                None
            }
            command => Some(command),
        }
    }
}

/// What waits for a conversation another writer holds, in the order it came.
struct Parked {
    commands: VecDeque<Command>,
    /// Times it was found taken again just as it was free: after `MISSES`, the rest go anyway.
    missed: u32,
    /// Which wait it is (`Command::Free`'s): one an earlier set was waiting on is let go of.
    wait: u64,
}

/// How often a conversation may be taken again just as it was free before what waits for it goes
/// anyway, each waiting its second (as every command once did): so each goes, however busy it is.
const MISSES: u32 = 3;

#[derive(Clone)]
struct Live {
    // Retain the rental's shared lock across preparation, retries and the running turn.
    _rental: Option<Arc<kuvo_store::locks::FileLock>>,
    /// Its folder isn't put away while it runs.
    _inside: Option<Arc<kuvo_store::folders::Inside>>,
    turn: RunningTurn,
    id: String,
    /// A summary you asked for, not a turn of its own work.
    compacting: bool,
    /// A native follow-up, with no user prompt to retry.
    agent_started: bool,
}

/// The account the turn actually ran on, even if another model was
/// selected while it ran. Settings watches the integration feed.
fn note_plan(run: &std::path::Path, provider: &str, outcome: &Outcome, feed: &crate::feed::Feed) {
    let refused = match outcome {
        Outcome::Failed(error) if error.kind == kuvo_store::plan_refusal::KIND => true,
        Outcome::Succeeded => false,
        _ => return,
    };
    if kuvo_store::plan_refusal::active(run, provider) != refused {
        kuvo_store::plan_refusal::set(run, provider, refused);
        feed.emit("integration.updated", serde_json::json!({"integrationID":provider}));
    }
}

/// What a conversation is doing now.
#[derive(Default)]
enum Doing {
    #[default]
    Idle,
    /// Its agent is getting ready for message `id`. `stop` once asked to
    /// stop meanwhile.
    Starting {
        stop: tokio_util::sync::CancellationToken,
        id: String,
        provider: String,
    },
    Running(Live),
    Stopping(Live),
    Files,
}

impl Doing {
    fn live(&self) -> Option<&Live> {
        match self {
            Self::Running(live) | Self::Stopping(live) => Some(live),
            _ => None,
        }
    }

    /// The turn under way, one still starting too: the id of what began it.
    fn turn(&self) -> Option<&str> {
        match self {
            Self::Starting { id, .. } => Some(id),
            _ => self.live().map(|live| live.id.as_str()),
        }
    }

    /// Whether a Stop for the turns `only` came too late for them: another is under way since,
    /// which goes on.
    fn is_past(&self, only: Option<&[String]>) -> bool {
        match (only, self.turn()) {
            (Some(only), Some(turn)) => !only.iter().any(|id| id == turn),
            _ => false,
        }
    }
}

struct RoutineTimer {
    at: u64,
    deadline: Instant,
    _task: tokio_util::task::AbortOnDropHandle<()>,
}

/// The resident's state of one conversation, beside what's saved of it.
#[derive(Default)]
struct Conversation {
    doing: Doing,
    waiting: Option<line::Waiting>,
    idle_at: Option<Instant>,
    /// A conversation that has used OpenCode, whose shared server should park sooner.
    opencode: bool,
    /// A Send Now or Resume waiting for the conversation to be free.
    go: bool,
    between_turns: std::sync::Weak<()>,
    // Resuming the queue lets routine timers run again while a late
    // autonomous continuation from the stopped turn is still declined.
    routine_stopped: bool,
    /// Its line couldn't be read as this resident started (`Service::restored`).
    unrestored: bool,
    /// A waiting line whose restart decision is deferred until we can
    /// read it, hear from the agent or finish an outstanding question.
    recovery: line::Recovery,
    routine_timer: Option<RoutineTimer>,
    routine_ready: u64,
    routine_judging: Option<Vec<routine::Candidate>>,
    /// The box looks at whether the line may go on (`LineGate`): nothing goes by itself until it
    /// answers. Over once a turn starts, or a Stop.
    asked: Option<Asked>,
    /// What the line would have gone on with but for a part that may not begin yet (`PartGate`).
    part_waits: Option<PartWaits>,
    /// The box's answer is being followed: the line doesn't ask again.
    cleared: bool,
    /// Messages being handed to the running turn, and whether each was
    /// taken back meanwhile.
    handing: BTreeMap<String, Arc<line::Handing>>,
    /// Only live acknowledgements from agents with no receipt to check.
    /// The writer may have already made its last pass through the line.
    accepted_without_receipt: BTreeSet<String>,
    /// Native child input sent, before the agent acknowledges it and opens its child writer.
    child_inputs: BTreeSet<String>,
    relays: BTreeMap<String, line::Relay>,
    retired: bool,
    /// Its startup transaction couldn't be read yet. Keep even an adopted turn
    /// here until the transaction is resolved, before touching its line.
    recovering: Option<Box<Update>>,
    /// Kept across attempts, including ones that read the header but fail later.
    recovery_wait: Option<(Instant, Duration)>,
    recovery_failed: bool,
    /// A deferred child still belongs to the replay that claimed it at startup.
    replay_with_parent: bool,
    waiting_files: Vec<Command>,
    editing: bool,
    checking: bool,
    /// The line was to go on while its agent was still asked what it read, and how the turn before
    /// ended (`advance`).
    behind_asked: Option<Option<bool>>,
    /// Messages its agent was asked about and nobody could settle: they wait for the person.
    left_to_person: BTreeSet<String>,
    /// How often they were looked at in vain (`line::LATE_CHECKS`).
    asked_in_vain: u8,
    /// A next-step delivery may be waiting; idle step notifications do not read disk.
    step_waiting: bool,
    step_seen_while_starting: bool,
    /// The turn an earlier resident left under way, being taken up here.
    recovered: Option<AdoptedTurn>,
    /// The turn that gets ready is one an earlier resident began.
    goes_on: bool,
    /// A turn its agent began on its own, taken: it starts before what waits in line.
    own: Option<line::OwnStart>,
    /// Explicit Stop also declines an agent's late autonomous continuation.
    decline_own: bool,
    /// The model its turn was put on while it got ready.
    switching: Option<crate::session::ModelRef>,
    /// What the person sent now that stops the turn only once that has its own message, or their
    /// answer.
    now_waits: Vec<String>,
    /// A Stop went at once, and its place among what waits for the conversation hasn't come yet
    /// (`Command::Stopped`): nothing starts before it.
    stopped_ahead: bool,
}

/// How long a quiet conversation keeps its agent threads.
const IDLE_CLOSE: Duration = Duration::from_secs(15 * 60);
const OPENCODE_IDLE_CLOSE: Duration = Duration::from_secs(3 * 60);

fn idle_close() -> Duration {
    if std::env::var_os("KUVO_TEST_PATH_ONLY").as_deref() == Some(std::ffi::OsStr::new("1"))
        && let Ok(ms) = std::env::var("KUVO_TEST_AGENT_IDLE_MS")
        && let Ok(ms) = ms.parse::<u64>()
    {
        return Duration::from_millis(ms.max(1));
    }
    IDLE_CLOSE
}

/// How long a turn asked to stop is waited for before its conversation goes without it.
const STOP_GRACE: Duration = Duration::from_secs(8);

/// Asked before a conversation's line starts its next message by itself after a turn. True: the
/// box says later whether it goes (`SessionRuns::go_on`). It answers at once, as this actor
/// waits for it.
pub type LineGate = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Whether a part of a group chat's work that waits (its conversation, `metadata.kuvo`) may begin
/// now. False: it stays where it is and the rest goes on, until the box has the line looked at
/// again (`SessionRuns::look_again`) or takes it out. It answers at once, as this actor waits for it.
pub type PartGate = Arc<dyn Fn(&str, &Value) -> bool + Send + Sync>;

/// The queue owner persists an age hold for this session and its steers.
pub type HoldOldLine = Arc<dyn Fn(String, Vec<String>) -> futures_util::future::BoxFuture<'static, io::Result<()>> + Send + Sync>;

/// What the line was about to go on with as it asked the box, for when it may.
struct Asked {
    ended: Option<bool>,
    go: bool,
}

/// What the line looks at again once a part may begin.
enum PartWaits {
    /// What may go after a restart, first looked at then.
    Restart { at: u64 },
    Turn(Asked),
}

#[derive(Clone)]
pub struct SessionRuns {
    agents: ResidentAgents,
    stop_grace: Duration,
    asks: LiveAsks,
    store: SessionStore,
    commands: mpsc::Sender<Command>,
    running: watch::Receiver<Arc<BTreeSet<String>>>,
    parents: watch::Receiver<Arc<BTreeSet<String>>>,
    turns: watch::Receiver<Arc<BTreeMap<String, String>>>,
    events: broadcast::Sender<InboxEvent>,
    restoring: Arc<update::Restorings>,
    said_before: u64,
    turn_ends: crate::sequence::NotedEnds,
    line_gate: Arc<std::sync::OnceLock<LineGate>>,
    part_gate: Arc<std::sync::OnceLock<PartGate>>,
    folders: Arc<std::sync::OnceLock<kuvo_store::folders::Folders>>,
    person: Arc<std::sync::OnceLock<person::Person>>,
}

impl SessionRuns {
    /// Ask the same actor that admits work, rather than relying on a cached session list.
    pub async fn rental_busy(&self) -> io::Result<bool> {
        self.call(|reply| Command::RentalBusy { reply }).await
    }
    pub async fn rental_revoke(&self) -> io::Result<Vec<String>> {
        self.call(|reply| Command::RentalRevoke { reply }).await
    }
    pub fn start(
        agents: ResidentAgents,
        store: SessionStore,
        home: PathBuf,
        location: ConfigLocation,
    ) -> Self {
        Self::start_after(agents, store, home, location, Update::default())
    }

    /// Start after an update: the turns the earlier resident's agents went
    /// on with are taken up before anything else starts.
    pub fn start_after(
        agents: ResidentAgents,
        store: SessionStore,
        home: PathBuf,
        location: ConfigLocation,
        update: Update,
    ) -> Self {
        let (runs, start) = Self::prepare_with_limits(
            agents,
            store,
            home,
            location,
            update,
            Arc::new(crate::turn_projection::Unheard),
            String::new(),
            None,
        );
        start(runs.notice_requests());
        runs
    }

    /// Attach the resident's queue, usage gate and outstanding asks before
    /// recovery can start a turn. The returned function starts the actor.
    pub fn prepare_with_limits(
        agents: ResidentAgents,
        store: SessionStore,
        home: PathBuf,
        location: ConfigLocation,
        update: Update,
        limits: Arc<dyn crate::PlanLimits>,
        computer: String,
        hold_old_line: Option<HoldOldLine>,
    ) -> (Self, impl FnOnce(NoticeRequests)) {
        let (commands, requests) = mpsc::channel(32);
        // Turns agents begin on their own come here, as line requests.
        let (offers, mut offered) = mpsc::unbounded_channel::<crate::session::OwnTurn>();
        let (routines, mut admitted) =
            mpsc::unbounded_channel::<crate::session::RoutineAdmission>();
        let store = store.with_own_turns(offers, routines);
        let routine_line = commands.downgrade();
        tokio::spawn(async move {
            while let Some(notice) = admitted.recv().await {
                let Some(commands) = routine_line.upgrade() else {
                    return;
                };
                let command = match notice {
                    crate::session::RoutineAdmission::Between { session, waiting } => {
                        Command::BetweenTurns { session, waiting }
                    }
                    crate::session::RoutineAdmission::Admitted { session, input } => {
                        Command::RoutineAdmitted {
                            session,
                            input: Box::new(input),
                        }
                    }
                    crate::session::RoutineAdmission::Retracted { session, id } => {
                        Command::RoutineRetracted { session, id }
                    }
                };
                if commands.send(command).await.is_err() {
                    return;
                }
            }
        });
        let waiting_line = commands.downgrade();
        let mut waits = store.person_waits().begun();
        tokio::spawn(async move {
            while let Some(session) = waits.recv().await {
                let Some(commands) = waiting_line.upgrade() else { return };
                if commands.send(Command::WaitsForPerson { session }).await.is_err() {
                    return;
                }
            }
        });
        let line = commands.downgrade();
        tokio::spawn(async move {
            while let Some(offer) = offered.recv().await {
                let Some(commands) = line.upgrade() else {
                    return;
                };
                let (reply, answer) = oneshot::channel();
                let request = line::Request::OwnTurn {
                    session: offer.session,
                    provider: offer.provider,
                    service_result: offer.service_result,
                    reply,
                };
                let sent = commands.send(Command::Line(request)).await.is_ok();
                drop(commands);
                let taken = sent && answer.await.ok().and_then(Result::ok).unwrap_or(false);
                let _ = offer.taken.send(taken);
            }
        });
        let (identities, parent_watch) = watch::channel(Arc::new(BTreeSet::new()));
        let (turn_ids, turns) = watch::channel(Arc::new(BTreeMap::new()));
        let mut parents = parent_watch.clone();
        let (active, running) = watch::channel(Arc::new(BTreeSet::new()));
        let background = store.background().clone();
        let mut changes = background.changes();
        tokio::spawn(async move {
            loop {
                let mut all = (**parents.borrow_and_update()).clone();
                all.extend(background.child_ids());
                active.send_if_modified(|old| {
                    if **old == all {
                        false
                    } else {
                        *old = Arc::new(all);
                        true
                    }
                });
                tokio::select! {
                    result = parents.changed() => if result.is_err() { break; },
                    result = changes.changed() => if result.is_err() { break; },
                    () = active.closed() => break,
                }
            }
        });
        let (events, _) = broadcast::channel(1024);
        let ends = crate::sequence::TurnEnds::open(&home.join("run/agents"));
        let said_before = ends.said_before();
        let turn_ends = ends.noted();
        let asks = store.ask_book();
        update::restore_allowances(&update, &store, &asks);
        store.set_child_settings(Settings {
            home: home.clone(),
            location,
        });
        let restoring = Arc::new(watch::channel(update::expected_asks(&update, &store)).0);
        let line_gate = Arc::new(std::sync::OnceLock::new());
        let part_gate = Arc::new(std::sync::OnceLock::new());
        let folders = Arc::new(std::sync::OnceLock::new());
        let person = Arc::new(std::sync::OnceLock::new());
        let service = Service {
            computer,
            limits,
            hold_old_line,
            line_gate: line_gate.clone(),
            part_gate: part_gate.clone(),
            folders: folders.clone(),
            person: person.clone(),
            idle_close: idle_close(),
            restoring: restoring.clone(),
            agents: agents.clone(),
            store: store.clone(),
            asks: asks.clone(),
            identities,
            turn_ids,
            settings: Settings {
                home: home.clone(),
                location,
            },
            events: events.clone(),
            ends: Arc::new(tokio::sync::Mutex::new(ends)),
            commands: commands.downgrade(),
            notices: line::notices(store.clone(), agents.feed().clone()),
        };
        let start = move |asks| {
            tokio::spawn(service.run(requests, update, asks));
        };
        let runs = Self {
            agents,
            stop_grace: STOP_GRACE,
            asks,
            store,
            commands,
            running,
            parents: parent_watch,
            turns,
            events,
            restoring,
            said_before,
            turn_ends,
            line_gate,
            part_gate,
            folders,
            person,
        };
        (runs, start)
    }

    /// The box's word on what a line may start by itself, attached once the box has its queues.
    pub fn use_line_gate(&self, gate: LineGate) {
        let _ = self.line_gate.set(gate);
    }

    /// The box's word on parts of a group chat's work. Until it's attached none begins: `look_again`
    /// follows.
    pub fn use_part_gate(&self, gate: PartGate) {
        let _ = self.part_gate.set(gate);
    }

    /// A part that may not begin yet may now have a word: goes on with what waits in `session`, or
    /// in every conversation.
    pub async fn look_again(&self, session: Option<&str>) -> io::Result<()> {
        let session = session.map(str::to_owned);
        self.commands.send(Command::LookAgain { session }).await.map_err(|_| stopped())
    }

    /// Who works in which folder here: a turn enters its own before it starts, which brings back a
    /// worktree that was put away, and keeps it until it ends.
    pub fn use_folders(&self, folders: kuvo_store::folders::Folders) {
        let _ = self.folders.set(folders);
    }

    /// Who takes back what an agent changed outside its folder as its messages go, and puts it back
    /// with them.
    pub fn use_own_changes(&self, own: Arc<dyn crate::session_store::OwnChanges>) {
        self.store.use_own_changes(own);
    }

    /// Whether the person is at one of their computers: said to an agent as a message comes to it
    /// without them.
    pub fn use_person(&self, person: tokio::sync::watch::Receiver<kuvo_store::at_computer::Presence>) {
        let _ = self.person.set(person);
    }

    /// The box's answer to a line that asked: its next message goes (`goes`), or waits. False if
    /// it doesn't wait for one any more.
    pub async fn go_on(&self, session: &str, goes: bool) -> io::Result<bool> {
        self.line(|reply| line::Request::GoOn { session: session.to_owned(), goes, reply }).await
    }

    /// Make way for the next resident: start nothing more, keep what waits
    /// behind turns that won't go on, and say what goes on. `held`: the
    /// conversations whose turns go on in held agents.
    pub async fn hand_over(&self, mut held: BTreeSet<String>) -> io::Result<Handover> {
        self.store.mark_own_handover();
        let roster = self.agents.roster();
        for entry in roster.all() {
            if let Ok(notes) = entry.agent.carried_turns().await {
                held.extend(
                    notes
                        .into_iter()
                        .filter(|note| note.turn.is_some())
                        .map(|note| note.session),
                );
            }
        }
        self.call(|reply| Command::HandOver { held, reply }).await
    }

    /// Once the approvals and questions a turn taken up after an update was
    /// waiting on are shown again (or have had their time): a client's read
    /// of them then shows them all.
    pub async fn asks_restored(&self, session: &str) {
        update::restored(&self.restoring, session).await;
    }

    /// Wait this long for a turn asked to stop, rather than the usual eight
    /// seconds.
    pub fn with_stop_grace(mut self, grace: Duration) -> Self {
        self.stop_grace = grace;
        self
    }

    pub fn asks(&self) -> &LiveAsks {
        &self.asks
    }

    /// The notices' exact live or restoring request IDs.
    pub fn notice_requests(&self) -> NoticeRequests {
        NoticeRequests::new(self.asks.pending(), &self.restoring)
    }

    /// Queue calls use a live ask port of the parent or its background child.
    pub async fn approve_queue_tool(
        &self,
        session: &str,
        caller: &str,
        name: &str,
        writing: bool,
        call: Option<&str>,
        ask_id: Option<&str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<bool> {
        // Like another MCP tool that changes things: Ask First's
        // command/edit rules require approval, but reads don't.
        let id = format!("queue-{}", ask_id.map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned));
        self.approve_tool(session, caller, name, call, id, writing, cancel).await
    }

    /// One of Kuvo's tools run through call_tool, weighed on the box as a direct call to it is:
    /// the conversation's own ask for that tool (`kuvo_<name>`), with its Blocks, rules, mode and
    /// remembered answers, shown on its running step (`call`), which is saved as that tool.
    pub async fn approve_own_tool(
        &self,
        session: &str,
        caller: &str,
        name: &str,
        call: Option<&str>,
        ask_id: Option<&str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<bool> {
        let id = format!("tool-{}", ask_id.map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned));
        self.approve_tool(session, caller, name, call, id, false, cancel).await
    }

    /// A shell command one of Kuvo's own tools runs for the conversation, asked by its live
    /// policy for `shell` and, when it runs outside the conversation's folder, for
    /// `external_directory`: its Blocks, rules, mode and remembered answers, shown on step `call`.
    pub async fn approve_command(
        &self,
        session: &str,
        caller: &str,
        command: &str,
        folder: Option<&str>,
        outside: Option<&str>,
        call: Option<&str>,
        ask_id: Option<&str>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<bool> {
        let id = format!("tool-{}", ask_id.map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned));
        let message = folder.map(|folder| format!("Runs in {folder}"));
        let allowed = self
            .approve_action(
                session,
                caller,
                "shell".into(),
                vec![command.to_owned()],
                call,
                id.clone(),
                false,
                message,
                cancel.clone(),
            )
            .await?;
        if !allowed {
            return Ok(false);
        }
        let Some(outside) = outside else {
            return Ok(true);
        };
        self.approve_action(
            session,
            caller,
            "external_directory".into(),
            vec![outside.to_owned()],
            call,
            format!("{id}-folder"),
            false,
            None,
            cancel,
        )
        .await
    }

    /// Ask on the live turn so role rules, remembered answers and cancellation
    /// work just as they do for the agent's own request.
    pub async fn approve_resource(
        &self, session: &str, caller: &str, action: &str, names: Vec<String>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<bool> {
        self.approve_action(session, caller, action.into(), names, None,
            format!("tool-{}", uuid::Uuid::new_v4()), false, None, cancel).await
    }

    async fn approve_tool(
        &self,
        session: &str,
        caller: &str,
        name: &str,
        call: Option<&str>,
        id: String,
        unclassified: bool,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<bool> {
        self.approve_action(
            session,
            caller,
            kuvo_store::own_tools::named(name),
            vec!["*".into()],
            call,
            id,
            unclassified,
            None,
            cancel,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn approve_action(
        &self,
        session: &str,
        caller: &str,
        action: String,
        resources: Vec<String>,
        call: Option<&str>,
        id: String,
        unclassified: bool,
        message: Option<String>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<bool> {
        use crate::session::PermissionAsk;
        let sink = self
            .call(|reply| Command::ToolAskSink {
                session: session.to_owned(),
                // Only the tools verified against a live step (including queue calls)
                // may use a child port. Shell and folder approvals still require the root.
                child: (caller != session && kuvo_store::own_tools::tool(&action).is_some())
                    .then(|| caller.to_owned()),
                reply,
            })
            .await?;
        let Some(mut sink) = sink else {
            return Ok(false);
        };
        if caller != session && let Some(child) = sink.for_caller(caller) {
            sink = child;
        }
        // Native child tools use their parent's approval card and remembered answers, but keep
        // the rules of the role that made the call, as their native permission hooks do.
        let role = if caller != session {
            let child = self.store.read(caller).await?.ok_or(io::ErrorKind::NotFound)?.into_fields();
            if let (Some(role), Some(source)) = (child["agent"].as_str(), self.agents.subagents()) {
                source.read().await?.rules_for(role)
            } else {
                None
            }
        } else {
            None
        };
        if let Some(role) = role {
            let Some(with_role) = sink.for_role(role) else {
                return Ok(false);
            };
            sink = with_role;
        }
        let ask = PermissionAsk {
            id: id.clone(),
            tool_call_id: call.map(str::to_owned),
            action,
            resources,
            save: vec![],
            message,
            metadata: Default::default(),
            already_weighed: false,
            unclassified,
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                sink.cancel_ask(&id).await?;
                Ok(false)
            }
            decision = sink.permission(ask) => Ok(decision?.decision != Decision::Reject && !cancel.is_cancelled()),
        }
    }

    /// The last place in the turns' order (`crate::sequence`) that may have been said before this
    /// resident started: every end it says comes after.
    pub fn said_before(&self) -> u64 {
        self.said_before
    }

    /// The turns' ends noted on this computer, each before it was said: what a listener that
    /// missed some looks back at.
    pub fn turn_ends(&self) -> crate::sequence::NotedEnds {
        self.turn_ends.clone()
    }

    /// The line's changes, as clients are told them.
    pub fn events(&self) -> broadcast::Receiver<InboxEvent> {
        self.events.subscribe()
    }

    /// Native forms take a reply. Posted question cards take
    /// an ordinary user message. Keep that message in the existing durable
    /// line, using the card's ID so both a retry and a rollback send it once.
    pub async fn reply_question(
        &self,
        key: AskKey,
        answer: crate::session::Answer,
    ) -> io::Result<()> {
        self.reply_question_by(key, answer, None).await
    }

    /// The lead is supplied by the authenticated tool caller, never by a client form.
    pub async fn reply_question_by(
        &self,
        key: AskKey,
        answer: crate::session::Answer,
        lead: Option<&str>,
    ) -> io::Result<()> {
        use crate::session::{Answer, CardAnswer};
        if matches!(answer, Answer::Queued { .. }) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let _guard = self.asks.settling(&key).await?;
        let (ask, posted, child) = {
            let pending = self.asks.pending();
            let current = pending.borrow();
            let found = current.get(&key).ok_or(ErrorKind::NotFound)?;
            match &found.ask {
                Ask::Question(ask) => (ask.clone(), found.posted, found.reply_child()),
                _ => return Err(ErrorKind::NotFound.into()),
            }
        };
        // A plain dismissal closes the card without starting the child again.
        if child.is_some() && matches!(answer, Answer::Dismissed { reason: None }) {
            return self.asks.reply(key, AskReply::Question(answer)).await;
        }
        let message = if posted { Some(key.posted_message()) } else { key.answer_message() };
        let words = message.and_then(|message| {
            let text = question_answer_text(&ask, &answer, posted)?;
            Some((message, text))
        });
        let Some((message, text)) = words else {
            return self.asks.reply(key, AskReply::Question(answer)).await;
        };
        // (Neither a lead's answer nor one put away with a reason is the person's.)
        let person = lead.is_none() && !matches!(answer, Answer::Dismissed { reason: Some(_) });
        let mut metadata = serde_json::json!({"kuvo":{"note":"askAnswer", "person": person}});
        // Private/native forms take the direct reply path above. Keep the posted answer
        // with its original question and author, even after the lead's audit list rolls over.
        if matches!(answer, Answer::Dismissed { .. }) {
            metadata["kuvo"]["note"] = "askDismissed".into();
            // (One with a reason was put away by its agent or a lead, not skipped by the person.)
            if lead.is_none() && matches!(answer, Answer::Dismissed { reason: None }) {
                let fields: Vec<_> = ask.fields.iter().map(|field| serde_json::json!({"question": field.asks(&ask.title)})).collect();
                metadata["kuvo"]["questionSkipped"] = serde_json::json!({
                    "turn": key.turn, "id": key.id, "call": ask.tool_call_id, "fields": fields,
                });
            }
        } else if let Answer::Submitted(values) = &answer {
            let fields: Vec<_> = ask.fields.iter().filter_map(|field| {
                let value = values.get(&field.key)?;
                Some(serde_json::json!({"question": field.asks(&ask.title), "answer": field.answer_text(Some(value))}))
            }).collect();
            metadata["kuvo"]["questionAnswer"] = serde_json::json!({
                "turn": key.turn, "id": key.id, "call": ask.tool_call_id, "by": lead, "fields": fields,
            });
            // A question with one choice can be changed from the chat, so its choices stay with it.
            if let ([field], None) = (ask.fields.as_slice(), lead)
                && let Some(choice) = field.one_choice(values.get(&field.key))
            {
                metadata["kuvo"]["questionAnswer"]["choice"] = choice;
            }
        }
        if self
            .asks
            .saved_reply(key.clone(), Ask::Question(ask))
            .await?
            .is_some()
        {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                "That question was answered already.",
            ));
        }
        let mut input = Input::new(message.clone(), text, vec![], Delivery::Steer);
        let kind = match answer {
            Answer::Submitted(_) => CardAnswer::Submitted,
            Answer::Dismissed { reason: Some(_) } => CardAnswer::Dismissed,
            Answer::Dismissed { reason: None } => CardAnswer::DismissedWithoutReason,
            Answer::Queued { .. } => return Err(ErrorKind::InvalidInput.into()),
        };
        input.card_answer = Some(kind);
        if posted {
            input.other.insert("questionTurn".into(), key.turn.clone().into());
        }
        input.metadata = metadata.as_object().cloned();
        // An answer wakes the waiting turn even if the resident is replaced
        // before it can hand the message over. Use the same receipt as Send Now.
        input.send_now = true;
        let target = child.unwrap_or_else(|| key.session.clone());
        let sent = self.prompt(target.clone(), input, None).await;
        // (One the agent had already, in other words: its card goes all the same, and you're told.)
        let kept = match &sent {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                self.store.has_message(&target, &message).await?
            }
            _ => false,
        };
        let sent = if kept {
            sent
        } else {
            sent?;
            Ok(())
        };
        // The message is durable in the line or in the accepting child's
        // transcript. The marker suppresses a duplicate card after restart.
        if let Err(error) = self
            .asks
            .reply(
                key,
                AskReply::Question(Answer::Queued {
                    message,
                    // (Kept: it heard an answer you gave before, not this one.)
                    dismissed: kind != CardAnswer::Submitted && !kept,
                }),
            )
            .await
            && error.kind() != ErrorKind::NotFound
            && error.kind() != ErrorKind::BrokenPipe
        {
            eprintln!("Kuvo could not mark a queued answer: {error}");
        }
        sent
    }

    /// The person picks another choice for a question they answered: a new message, which wakes the
    /// agent as the first answer did. The old one stays.
    pub async fn change_answer(&self, session: &str, message: &str, values: &serde_json::Map<String, Value>) -> io::Result<()> {
        let was = self.store.changeable(session, message).await?;
        let refused = |words: &str| io::Error::new(ErrorKind::InvalidInput, words);
        let value = was.choice["key"].as_str()
            .and_then(|key| values.get(key)?.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| refused("Pick one of the choices."))?;
        if was.choice["picked"] == value {
            return Ok(());
        }
        let label = was.choice["options"].as_array().into_iter().flatten()
            .find(|option| option["value"] == value)
            .and_then(|option| option["label"].as_str());
        let answer = match label {
            Some(label) => label,
            None if was.choice["custom"] == true => value,
            None => return Err(refused("Pick one of the choices.")),
        };
        // (The same change sent twice is the same message.)
        let id = {
            use sha2::Digest;
            format!("msg_ask_{}", hex::encode(sha2::Sha256::digest(format!("{message}\n{value}"))))
        };
        let mut choice = was.choice.clone();
        choice["picked"] = value.into();
        let text = format!(
            "[Decision changed] The user changed their answer to a question of yours.\n\n{}\n{answer}\n\nTheir answer before: {}",
            was.question, was.answer,
        );
        let mut input = Input::new(id, text, vec![], Delivery::Steer);
        input.metadata = serde_json::json!({"kuvo": {"note": "askAnswer", "person": true, "questionAnswer": {
            "changes": message, "by": null, "choice": choice,
            "fields": [{"question": was.question, "answer": answer}],
        }}}).as_object().cloned();
        // (It goes the way the first answer went, into the turn under way or as a new one.)
        input.card_answer = Some(crate::session::CardAnswer::Submitted);
        input.send_now = true;
        self.prompt(session.to_owned(), input, None).await.map(|_| ())
    }

    pub async fn reply_permission(
        &self,
        key: AskKey,
        answer: impl Into<PermissionReply>,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<()> {
        let answer = answer.into();
        if cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        if answer.decision == Decision::Reject {
            return self
                .asks
                .reply(key, AskReply::Permission(PermissionReply::denied(answer.message)))
                .await;
        }
        let ask = {
            let pending = self.asks.pending();
            let current = pending.borrow();
            match current.get(&key).map(|found| &found.ask) {
                Some(Ask::Permission(ask)) => ask.clone(),
                _ => return Err(ErrorKind::NotFound.into()),
            }
        };
        let policy = self.asks.policy(key.clone()).await?;
        policy.verify_reply(&ask).await?;
        if cancelled() {
            return Err(ErrorKind::Interrupted.into());
        }
        self.asks
            .reply(key.clone(), AskReply::Permission(PermissionReply::new(answer.decision)))
            .await?;
        if answer.decision != Decision::Always {
            return Ok(());
        }
        let saved = remember(&ask);
        policy.remember(&ask);
        let others = {
            let watched = self.asks.pending();
            let pending = watched.borrow();
            pending
                .iter()
                .filter_map(|(other, ask)| match &ask.ask {
                    Ask::Permission(ask) if other.session == key.session && covers(&saved, ask) => {
                        Some((other.clone(), ask.clone()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for (other, ask) in others {
            if let Ok(other_policy) = self.asks.policy(other.clone()).await
                && other_policy.verify_reply(&ask).await.is_ok()
            {
                other_policy.remember(&ask);
                let _ = self
                    .asks
                    .reply(other, AskReply::Permission(PermissionReply::new(Decision::Once)))
                    .await;
            }
        }
        Ok(())
    }

    /// Wait until startup has taken up recoverable holders and read the
    /// native turn state, including a recovered turn still getting ready.
    pub async fn active_turns(&self) -> io::Result<BTreeSet<String>> {
        self.call(|reply| Command::ActiveTurns { reply }).await
    }

    pub fn running(&self) -> Arc<BTreeSet<String>> {
        let parents = self.parents.borrow();
        let children = self.store.background().child_ids();
        if children.is_empty() {
            parents.clone()
        } else {
            let mut all = (**parents).clone();
            all.extend(children);
            Arc::new(all)
        }
    }

    /// The turn each running conversation is in, by the id of what began it (a subagent's has
    /// none): what a Stop names (`interrupt_turns`).
    pub fn turns(&self) -> Arc<BTreeMap<String, String>> {
        self.turns.borrow().clone()
    }

    /// The turn under way in `session` now, one still starting too.
    pub async fn current_turn(&self, session: String) -> io::Result<Option<String>> {
        self.call(|reply| Command::Turn { session, reply }).await
    }

    pub fn changes(&self) -> watch::Receiver<Arc<BTreeSet<String>>> {
        let mut watch = self.running.clone();
        watch.mark_unchanged();
        watch
    }

    /// Put a message in the conversation's line: into the turn under way
    /// where its agent takes one partway, now when nothing runs, or after.
    /// Sent twice, it goes once. `handoff` is the box's token for this
    /// attempt; one whose handoff was cancelled is refused.
    pub async fn prompt(
        &self,
        session: String,
        input: Input,
        handoff: Option<String>,
    ) -> io::Result<()> {
        kuvo_telemetry::origins::arrived(&input.id);
        if input.synthetic.is_none()
            && input.card_answer.is_none()
            && self.running().contains(&session)
        {
            use kuvo_telemetry::catalog::{Feature, FeatureUsed};
            let feature = match input.delivery {
                crate::inbox::Delivery::Steer => Feature::MessageSteered,
                _ => Feature::MessageQueued,
            };
            kuvo_telemetry::record(FeatureUsed { feature: Some(feature) });
        }
        self.line(|reply| line::Request::Prompt {
            session,
            input: Box::new(input),
            handoff,
            reply,
        })
        .await
    }

    /// The archive write shares the actor that admits prompts and advances its line.
    pub async fn archive_idle(
        &self, session: String, activity: u64, descendants: BTreeSet<String>, held: BTreeSet<String>,
        patch: crate::session_store::SessionPatch, external_waiting: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> io::Result<Option<serde_json::Map<String, Value>>> {
        self.line(|reply| line::Request::ArchiveIdle { session, activity, descendants, held, patch, external_waiting, reply }).await
    }

    /// An app note in the same durable line, for the next turn only, whose words are for the person
    /// (a new bot's first).
    pub async fn synthetic(
        &self,
        session: String,
        text: String,
        description: Option<String>,
    ) -> io::Result<()> {
        let id = SessionStore::make_id("msg")?;
        let mut input = Input::new(id, text, vec![], crate::inbox::Delivery::Steer);
        input.synthetic = Some(crate::inbox::Synthetic {
            description,
            metadata: serde_json::json!({ "kuvo": { "answersYou": true } }).as_object().cloned(),
        });
        self.prompt(session, input, None).await
    }

    /// Whether the conversation's transcript has this message.
    pub async fn has_message(&self, session: &str, id: &str) -> io::Result<bool> {
        self.store.has_message(session, id).await
    }

    /// The conversation's last `limit` rows, newest first.
    pub async fn recent(&self, session: &str, limit: u32) -> io::Result<Vec<Value>> {
        Ok(self
            .store
            .message_page(
                session,
                None,
                limit,
                crate::session_store::MessageOrder::NewestFirst,
            )
            .await?
            .map(|page| page.messages)
            .unwrap_or_default())
    }

    /// What waits in the conversation's line, as clients list it.
    pub async fn inbox(&self, session: &str) -> io::Result<Option<Vec<Input>>> {
        self.store.line(session).await
    }

    /// The same, each as clients read it.
    pub async fn listed(&self, session: &str) -> io::Result<Option<Vec<Value>>> {
        let mut turn = None;
        loop {
            let Some(line) = self.store.line(session).await? else { return Ok(None) };
            let known = turn.as_ref().and_then(Option::as_deref);
            if line.iter().any(|input| (input.begins_unanswered() || input.turned_away(None)) && known != Some(input.id.as_str())) {
                // (Read again after: the turn could have ended, or the next begun, in between.)
                let now = self.current_turn(session.to_owned()).await?;
                if turn.as_ref() != Some(&now) {
                    turn = Some(now);
                    continue;
                }
            }
            let mut listed: Vec<_> = line.iter().map(|input| input.listed_in(session, known)).collect();
            if listed.iter().any(|item| item["unconfirmed"] == true)
                && let Some(left) = self.call(|reply| Command::Unsettled { session: session.to_owned(), reply }).await?
            {
                for item in listed.iter_mut().filter(|item| item["unconfirmed"] == true
                    && !item["id"].as_str().is_some_and(|id| left.contains(id)))
                {
                    item["settling"] = true.into();
                }
            }
            // (While that still holds, another would be turned away as well: it only stays.)
            if listed.iter().any(|item| item["turnedAway"] == true)
                && self.call(|reply| Command::TurnsAway { session: session.to_owned(), reply }).await?
            {
                for item in &mut listed {
                    item.as_object_mut().and_then(|item| item.remove("turnedAway"));
                }
            }
            if !listed.is_empty() && !self.turns.borrow().contains_key(session)
                && let Some((wait, _)) = line::before_turn(&self.agents, &self.store, session).await
            {
                for item in &mut listed {
                    item["turnWait"] = serde_json::json!({ "turn": wait.turn, "line": wait.line, "commands": wait.commands });
                }
            }
            return Ok(Some(listed));
        }
    }

    /// Whether an agent on `model` takes a message partway through its turn (`Agent::takes_steers`).
    pub fn takes_steers(&self, model: &Value) -> bool {
        model["providerID"].as_str().and_then(Provider::of_model)
            .and_then(|provider| Some(self.agents.roster().find(&provider)?.agent.takes_steers()))
            .unwrap_or(true)
    }

    /// Steer (it goes next, and now if nothing runs) or queue a waiting
    /// message. `into`: steered into the turn under way, where its agent
    /// takes one partway.
    pub async fn set_delivery(
        &self,
        session: String,
        id: String,
        delivery: Delivery,
        into: bool,
    ) -> io::Result<()> {
        self.line(|reply| line::Request::SetDelivery {
            session,
            id,
            delivery,
            into,
            now: false,
            retry: false,
            reply,
        })
        .await
        .map(drop)
    }

    /// Shared queue delivery: native steering, or selection after the current turn.
    pub async fn advance_line(&self, session: String, id: String, now: bool) -> io::Result<bool> {
        self.advance_line_retry(session, id, now, now).await
    }

    pub async fn advance_line_retry(&self, session: String, id: String, now: bool, retry: bool) -> io::Result<bool> {
        self.line(|reply| line::Request::SetDelivery {
            session,
            id,
            delivery: Delivery::Steer,
            into: true,
            now,
            retry,
            reply,
        })
        .await
    }

    /// A command offer can only release its own wait. A late press leaves
    /// ordinary queue delivery in charge, even when another turn is live.
    pub async fn stop_and_send(&self, session: String, id: String, offer: String) -> io::Result<bool> {
        let stop = self.line(|reply| line::Request::StopAndSend {
            session, id, offer, reply,
        }).await?;
        let background = self.store.background();
        futures_util::future::join_all(stop.iter().map(|id| background.stop(id))).await;
        Ok(!stop.is_empty())
    }

    /// Take a waiting message back. `defer`: one being handed to the agent
    /// is taken back if the agent doesn't take it.
    pub async fn cancel_input(
        &self,
        session: String,
        id: String,
        defer: bool,
    ) -> io::Result<Cancelled> {
        self.line(|reply| line::Request::Cancel {
            session,
            id,
            defer,
            reply,
        })
        .await
    }

    /// Change a waiting message's words and files in its place, if it's still at `edit`'s
    /// revision: the line decides it between deliveries, so it goes once, edited or not.
    pub async fn edit_input(&self, session: String, id: String, edit: LineEdit) -> io::Result<Edited> {
        self.line(|reply| line::Request::Edit {
            session,
            id,
            edit,
            reply,
        })
        .await
    }

    /// Keep a waiting message held while it's open for editing (`hold`), or let it go again as
    /// it was: saved or cancelled, what waited goes on once the turn has ended.
    pub async fn edit_hold(&self, session: String, id: String, hold: bool) -> io::Result<bool> {
        self.line(|reply| line::Request::EditHold {
            session,
            id,
            hold,
            reply,
        })
        .await
    }

    /// Renew the lease on a message open for editing: false once it's no longer held.
    pub async fn renew_edit(&self, session: String, id: String) -> io::Result<bool> {
        self.line(|reply| line::Request::EditRenew { session, id, reply })
            .await
    }

    /// Whether the conversation has this message, waiting or sent, written
    /// to disk before answering.
    pub async fn confirm_prompt(&self, session: String, id: String) -> io::Result<bool> {
        self.line(|reply| line::Request::Confirm { session, id, reply })
            .await
    }

    /// Keep a late arrival of this attempt from landing after a Delete. False
    /// when the conversation already has the message.
    pub async fn cancel_handoff(
        &self,
        session: String,
        id: String,
        token: String,
    ) -> io::Result<bool> {
        self.line(|reply| line::Request::CancelHandoff {
            session,
            id,
            token,
            reply,
        })
        .await
    }

    /// An idle conversation can move here as one file operation, so no message
    /// may start using its old directory during the move.
    pub async fn move_project(&self, session: String, directory: String, folders: Vec<String>)
        -> io::Result<Option<serde_json::Map<String, Value>>>
    {
        self.place_project(session,directory,folders,None).await
    }
    pub async fn place_project(&self,session:String,directory:String,folders:Vec<String>,arrival:Option<String>)
        -> io::Result<Option<serde_json::Map<String, Value>>>
    {
        self.call(|reply| Command::MoveProject { session, arrival, directory, folders, reply }).await
            .map(|value| value.as_object().cloned())
    }

    /// The conversation's mode from its next message on.
    /// The conversation's folder.
    pub async fn directory(&self, session: &str) -> Option<String> {
        let header = self.store.read(session).await.ok()??;
        header.directory().map(str::to_owned)
    }

    /// Resolves an older automatic model selection without reading its obsolete settings.
    pub async fn resolve_legacy_model(&self, session: &str) -> io::Result<Option<Value>> {
        resolve_legacy_model(&self.store, &self.agents, session).await
    }

    /// Puts the conversation on `model` from its next turn: one of an agent connected here. (The
    /// turn under way goes on there with `switch_turn`.)
    /// `None` when the conversation isn't here; otherwise the model it was on, when it changed.
    pub async fn select_model(
        &self,
        session: &str,
        model: Value,
        said: Option<String>,
        agents: &ResidentAgents,
    ) -> io::Result<Option<Option<Value>>> {
        let connected = model["providerID"]
            .as_str()
            .and_then(Provider::of_model)
            .is_some_and(|provider| agents.roster().find(&provider).is_some());
        self.store.select_model(session, model, said, connected).await
    }

    /// The turn under way in `session` goes on on the model the conversation was put on
    /// (`select_model`), once the step it's at is done. That turn, or `None` with none under way.
    /// One that couldn't be told of it ends as it is: the conversation's next turn is on that model.
    pub async fn switch_turn(&self, session: &str) -> Option<Switched> {
        match self.line(|reply| line::Request::Switch { session: session.to_owned(), reply }).await {
            Ok(turn) => turn,
            Err(error) => {
                eprintln!("Kuvo could not put the turn of {session} on another model: {error}");
                Some(Switched::next_turn())
            }
        }
    }

    pub async fn select_agent(
        &self,
        session: &str,
        agent: &str,
    ) -> io::Result<Option<Option<Value>>> {
        self.store.select_agent(session, agent).await
    }

    /// Summarize the conversation with the agent that holds it: now, or once
    /// the turn under way ends. Refused, in a sentence, when it can't be.
    pub async fn compact(&self, session: String) -> io::Result<Compacting> {
        self.line(|reply| line::Request::Compact { session, reply })
            .await
    }

    /// A pending card answer must finish on its original computer.
    pub async fn ready_to_move(&self, session: &str) -> io::Result<()> {
        if self.store.line(session).await?.is_some_and(|line| line.iter().any(|input| input.card_answer.is_some())) {
            return Err(io::Error::other("An answer is still on its way to this session. Let it finish here first."));
        }
        Ok(())
    }

    pub async fn pause_for_move(
        &self, session: &str, turn: &str, since: tokio::time::Instant, deadline: tokio::time::Instant,
        mut cancel: watch::Receiver<bool>, check: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(running) = self.call(|reply| Command::MoveTurn {
            session: session.to_owned(), turn: turn.to_owned(), reply,
        }).await? else { return Ok(()) };
        let reason = tokio::select! {
            biased;
            _ = cancel.wait_for(|stop| *stop) => return Err(io::ErrorKind::Interrupted.into()),
            result = running.finished() => { result?; None },
            _ = running.move_step(since) => Some("step"),
            _ = tokio::time::sleep_until(deadline) => Some("timeout"),
        };
        if let Some(reason) = reason {
            self.ready_to_move(session).await?;
            check()?;
            running.pause(reason).await?;
        }
        // The runtime and the inbox observe the same end independently.
        // Until turn_ended publishes it, cut_for_move would still see
        // this turn as live and leave its continuation out of the queue.
        self.turns.clone()
            .wait_for(|turns| turns.get(session).is_none_or(|id| id != turn))
            .await
            .map(drop)
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    pub async fn cut_for_move(&self, session: &str, turn: &str) -> io::Result<bool> {
        // A cancellation can reach the move driver before wake_saved has
        // decided which turns survived. Go through the actor first, as the
        // normal pause does. Never replay a turn its holder took up again.
        if self.current_turn(session.to_owned()).await?.is_some() {
            return Ok(false);
        }
        Ok(self.store.last_turn_end(session).await?.is_some_and(|end|
            end["outcome"] == "interrupted" && (
                end["metadata"]["kuvo"]["moveCut"]["turn"] == turn ||
                end["metadata"]["kuvo"]["interruptedTurn"] == turn)))
    }

    pub async fn stop_move_commands(
        &self, session: &str, mut check: impl FnMut() -> io::Result<()>,
        mut stopped: impl FnMut(String) -> io::Result<()>,
    ) -> io::Result<()> {
        let background = self.store.background();
        for job in background.running(session, false) {
            check()?;
            if background.stop_running(&job.id).await {
                // Several adapters acknowledge the request before their terminal list
                // changes. Don't tell the session it stopped until its owner confirms.
                let mut changed = background.changes();
                let ended = changed.wait_for(|_| !background.command(&job.id).is_some_and(|c| c.running));
                tokio::time::timeout(Duration::from_secs(15), ended).await
                    .map_err(|_| io::Error::other("A command is still running here. Try the move again."))?
                    .map_err(|_| io::ErrorKind::BrokenPipe)?;
                stopped(job.command)?;
            }
        }
        check()?;
        self.line(|reply| line::Request::StopBackground { session: session.to_owned(), commands: false, reply })
            .await.map(drop)
    }

    pub async fn interrupt(&self, session: String) -> io::Result<bool> {
        self.interrupt_and(session, false).await
    }

    /// Stop the turn under way. `resume`: what you steered goes next (Send
    /// Now); with nothing running, it starts now.
    pub async fn interrupt_and(&self, session: String, resume: bool) -> io::Result<bool> {
        self.stop(session, resume, None).await
    }

    /// Stop the turn under way if it's one of `turns` (those on screen as Stop was pressed):
    /// another begun since goes on, and false. Looked at as it's stopped, so however late it
    /// comes it never stops a turn it isn't for.
    pub async fn interrupt_turns(&self, session: String, turns: Vec<String>) -> io::Result<bool> {
        self.stop(session, false, Some(turns)).await
    }

    async fn stop(&self, session: String, resume: bool, only: Option<Vec<String>>) -> io::Result<bool> {
        let stopping = self
            .line(|reply| line::Request::Interrupt {
                session,
                resume,
                only,
                reply,
            })
            .await?;
        match stopping {
            line::Stopping::Turn(turn) => {
                turn.interrupt().await?;
                Ok(true)
            }
            line::Stopping::Starting | line::Stopping::Child => Ok(true),
            line::Stopping::Nothing => Ok(false),
        }
    }

    /// Stop the native children, commands and helper tasks left by this conversation, not its turn.
    pub async fn stop_background(&self, session: String) -> io::Result<bool> {
        self.line(|reply| line::Request::StopBackground { session, commands: true, reply })
            .await
    }

    pub async fn branch(&self, session: &str, before: &str) -> io::Result<Value> {
        self.store.branch(session, before).await
    }

    pub async fn revert_status(&self, session: &str, message: &str) -> io::Result<Value> {
        self.store.revert_status(session, message).await
    }

    pub async fn stage_revert(&self, session: String, message: String) -> io::Result<Value> {
        let agent = crate::turn_facts::agent_in(&session);
        let staged = self
            .call(|reply| Command::Revert {
                session,
                message: Some(message),
                reply,
            })
            .await;
        if staged.is_ok() {
            kuvo_telemetry::record(kuvo_telemetry::catalog::TurnReverted { agent });
        }
        staged
    }

    /// Replace a delivered user message, using the ordinary durable delivery line.
    pub async fn edit_resend(
        &self,
        session: String,
        message: String,
        input: Input,
        names: EditNameLookup,
    ) -> io::Result<Value> {
        self.call(|reply| Command::EditResend {
            session,
            message,
            input: Box::new(input),
            names,
            reply,
        })
        .await
    }

    /// The answer names the files that stay as they are, as Undo's does.
    pub async fn clear_revert(&self, session: String) -> io::Result<Value> {
        self.call(|reply| Command::Revert {
            session,
            message: None,
            reply,
        })
        .await
    }

    /// Delete a conversation as the bridge does: no turn starts meanwhile, the
    /// running one stops first, and its subagents' conversations go with it
    /// unless a fork's steps still show them. False when it wasn't here.
    pub async fn delete(&self, session: String) -> io::Result<bool> {
        Box::pin(self.delete_retired(session, true)).await
    }

    /// Retire a moved conversation without touching native files the move journal retains.
    pub async fn retire_moved(&self, session: String) -> io::Result<bool> {
        Box::pin(self.delete_retired(session, false)).await
    }

    pub async fn menu_work(&self, id: &str) -> io::Result<session_menu::Work> {
        let turn = self.current_turn(id.to_owned()).await?;
        self.store.menu_work(id, turn).await
    }

    /// Once reserved, call ordinary deletion on each, side chats first.
    /// This keeps the same bounded stop even for an agent that won't finish.
    pub async fn reserve_menu_delete(&self, session: String, read: BTreeMap<String, session_menu::Read>,
        decided: Decided) -> io::Result<bool> {
        self.call(|reply| Command::RetireMenu { session, read, decided, reply }).await
    }

    /// Delete a conversation and its side chats only if nothing of theirs goes on or waits
    /// (`held`: those at work outside this actor), `sides` are all it has, and each was last
    /// changed when it says (`updated`: the conversation). Decided for all of them where messages
    /// are let in, and told to `decided` there: one that came first keeps them, and its turn goes
    /// on; one that comes after is refused. Those that went; none when they stay, or it isn't here.
    pub async fn delete_idle(
        &self,
        session: String,
        updated: Option<u64>,
        sides: BTreeMap<String, Option<u64>>,
        held: BTreeSet<String>,
        decided: Decided,
    ) -> io::Result<Option<BTreeSet<String>>> {
        let retired = self
            .call(|reply| Command::RetireIdle {
                session: session.clone(),
                updated,
                sides: sides.clone(),
                held,
                decided,
                reply,
            })
            .await?;
        let Some(failed) = retired else { return Ok(None) };
        let mut gone = BTreeSet::new();
        // (Its side chats first: stopped partway, it's still there to delete again.)
        for side in sides.into_keys() {
            match Box::pin(self.take_out(side.clone(), true, None, failed.contains(&side))).await {
                Ok(true) => {
                    gone.insert(side);
                }
                Ok(false) => {}
                Err(error) => eprintln!("Kuvo could not delete side chat {side} with its conversation: {error}"),
            }
        }
        if Box::pin(self.take_out(session.clone(), true, None, failed.contains(&session))).await? {
            gone.insert(session);
        }
        Ok(Some(gone))
    }

    async fn delete_retired(&self, session: String, native: bool) -> io::Result<bool> {
        let mut changed = self.store.background().changes();
        if self.store.background().has_child(&session) {
            self.interrupt(session.clone()).await?;
            let stopped = async {
                while self.store.background().child_ids().contains(&session) {
                    if changed.changed().await.is_err() {
                        break;
                    }
                }
            };
            let _ = tokio::time::timeout(self.stop_grace, stopped).await;
        }
        let (live, recovering) = self
            .call(|reply| Command::Retire {
                session: session.clone(),
                reply,
            })
            .await?;
        self.take_out(session, native, live, recovering).await
    }

    /// A retired conversation's turn stopped, and it and its subagents' conversations removed.
    async fn take_out(&self, session: String, native: bool, live: Option<Live>, recovering: bool) -> io::Result<bool> {
        let deleted = async {
            if let Some(live) = live {
                // One that doesn't stop is given up on: what it says after
                // can't bring the conversation back.
                let stopping = async {
                    let _ = live.turn.interrupt().await;
                    let _ = live.turn.finished().await;
                };
                let _ = tokio::time::timeout(self.stop_grace, stopping).await;
            }
            for entry in self.agents.roster().all() {
                entry.agent.close_thread(&session).await?;
            }
            let headers = self.store.headers().await?;
            let children = headers
                .iter()
                .filter(|header| header.parent() == Some(session.as_str()))
                .map(|header| header.id().to_owned())
                .collect::<Vec<_>>();
            for child in children {
                let mut shown = false;
                for other in &headers {
                    if other.id() != session
                        && other.id() != child
                        && self.store.shows_subagent(other.id(), &child).await?
                    {
                        shown = true;
                        break;
                    }
                }
                if !shown {
                    Box::pin(self.delete_retired(child, native)).await?;
                }
            }
            if native {
                self.store.delete_retired(&session, recovering,
                    crate::opencode::delete_native(&self.store, &self.agents, &session)).await
            } else {
                self.store.retire_moved(&session).await
            }
        }
        .await;
        let _ = self.commands.send(Command::Release { session }).await;
        deleted
    }

    async fn line<T>(&self, request: impl FnOnce(Reply<T>) -> line::Request) -> io::Result<T> {
        self.call(|reply| Command::Line(request(reply))).await
    }

    async fn call<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> io::Result<T> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| stopped())?;
        response.await.map_err(|_| stopped())?
    }
}

#[derive(Clone)]
struct Service {
    computer: String,
    hold_old_line: Option<HoldOldLine>,
    idle_close: Duration,
    limits: Arc<dyn crate::PlanLimits>,
    line_gate: Arc<std::sync::OnceLock<LineGate>>,
    part_gate: Arc<std::sync::OnceLock<PartGate>>,
    folders: Arc<std::sync::OnceLock<kuvo_store::folders::Folders>>,
    person: Arc<std::sync::OnceLock<person::Person>>,
    agents: ResidentAgents,
    store: SessionStore,
    asks: LiveAsks,
    identities: watch::Sender<Arc<BTreeSet<String>>>,
    turn_ids: watch::Sender<Arc<BTreeMap<String, String>>>,
    settings: Settings,
    events: broadcast::Sender<InboxEvent>,
    /// The turns' ends, in order: each noted, then said (by this actor only, one at a time).
    ends: Arc<tokio::sync::Mutex<crate::sequence::TurnEnds>>,
    commands: mpsc::WeakSender<Command>,
    restoring: Arc<update::Restorings>,
    /// Notices for subagents' conversations, written one after another off the actor
    /// (`Service::notice`).
    notices: mpsc::UnboundedSender<(String, String)>,
}

type Prepared = (String, io::Result<Live>);
enum FileOperation {
    MovedProject,
    Staged,
    Cleared,
    Edited {
        message: String,
        input: Box<Input>,
        directory: PathBuf,
    },
}
type KeptFiles = (String, FileOperation, io::Result<Value>, Reply<Value>);

/// The actor's state: every conversation it knows of now, and the tasks it
/// waits on.
struct State {
    requests: NoticeRequests,
    conversations: BTreeMap<String, Conversation>,
    /// Only conversations with open threads have deadlines; the first is the next wake.
    idle: BTreeSet<(Instant, String)>,
    preparations: JoinSet<Prepared>,
    files: JoinSet<KeptFiles>,
    handover_waiting: Vec<(BTreeSet<String>, Reply<Handover>)>,
    turns: JoinSet<(String, io::Result<Option<Outcome>>)>,
    /// Making way for the next resident: nothing more starts here.
    closing: bool,
    /// Turns that ended while their conversation was busy: whether each succeeded, and which
    /// wait it is (`AfterEnd`'s). What follows their end waits for the conversation
    /// (`Service::after_end`).
    after_ends: BTreeMap<String, (bool, u64)>,
    /// Conversations whose agent is asked to summarize, if they're past the limit, as their end
    /// is followed (Antigravity's: it takes no limit of its own).
    summarize_after: BTreeSet<String>,
    /// The last wait given out.
    after_end_waits: u64,
    /// Commands for conversations another writer holds (or held as they came), each
    /// conversation's in the order they came: they go once it's free (`Command::Free`), and
    /// no other conversation's wait for them (`Service::handle`).
    parked: BTreeMap<String, Parked>,
    /// The last wait given out to a parked set.
    parked_waits: u64,
    /// Commands a command passed on (a subagent's message, for the conversation that started
    /// it; what waited for a turn that failed to start, and what follows it), handled as soon as
    /// that command is done, before anything after it (`Service::pass_on`): in the order they
    /// would have gone from inside it. Never from inside it: in a debug build each command's
    /// frames take most of a megabyte of stack, and two at once overflowed the 2 MiB of an async
    /// worker, ending the box.
    passed_on: VecDeque<Command>,
    /// A command is under way (`Service::run_command`): none may start inside it.
    running: bool,
}

impl State {
    fn disarm_idle(&mut self, session: &str) {
        if let Some(at) = self.conversation(session).idle_at.take() {
            self.idle.remove(&(at, session.to_owned()));
        }
    }

    fn conversation(&mut self, session: &str) -> &mut Conversation {
        self.conversations.entry(session.to_owned()).or_default()
    }
}

impl Service {
    /// What `session`'s turn writes, told on the line as it's written.
    fn tell(&self, session: &str) -> crate::turn_told::Tell {
        let (events, session) = (self.events.clone(), session.to_owned());
        Arc::new(move |told| {
            let _ = events.send(InboxEvent::Told { session: session.clone(), told });
        })
    }

    async fn run(self, commands: mpsc::Receiver<Command>, update: Update, requests: NoticeRequests) {
        self.store.set_reads(Some(self.reads()));
        let store = self.store.clone();
        self.run_until_closed(commands, update, requests).await;
        store.set_reads(None);
    }

    async fn recover_saved(&self, session: &str, child: bool) -> io::Result<()> {
        let line = self.store.rewinding(session).await;
        self.store.recover_edit(&line).await?;
        if child {
            self.store.recover_child_end(session).await?;
        }
        match self.store.recover_revert(&line, self.agents.roster()).await {
            // A malformed agent record is refused by the operation that needs it,
            // with its file named. It isn't a transient read failure.
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                eprintln!("Kuvo could not read the agent record in {session}: {error}");
                Ok(())
            }
            result => result,
        }
    }

    async fn run_until_closed(self, mut commands: mpsc::Receiver<Command>, mut update: Update, requests: NoticeRequests) {
        let mut state = State {
            requests,
            conversations: BTreeMap::new(),
            idle: BTreeSet::new(),
            preparations: JoinSet::new(),
            files: JoinSet::new(),
            handover_waiting: Vec::new(),
            turns: JoinSet::new(),
            closing: false,
            after_ends: BTreeMap::new(),
            summarize_after: BTreeSet::new(),
            after_end_waits: 0,
            parked: BTreeMap::new(),
            parked_waits: 0,
            passed_on: VecDeque::new(),
            running: false,
        };
        for entry in self.agents.roster().all() {
            if let Ok(sessions) = entry.agent.open_sessions().await {
                for session in sessions {
                    state.conversation(&session).opencode |=
                        entry.account.kind == crate::accounts::AgentKind::OpenCode;
                    self.arm_idle(&mut state, &session);
                }
            }
        }
        // Repair transactions before any saved line can send its next message.
        if let Ok(headers) = self.store.headers().await {
            for header in headers {
                let session = header.id();
                if let Err(error) = self.recover_saved(session, header.parent().is_some()).await {
                    eprintln!("Kuvo will retry recovering {session}: {error}");
                    let pending = update.for_later(session);
                    state.conversation(session).recovering = Some(Box::new(pending));
                    self.check_steers_soon(&mut state, session);
                }
            }
        }
        let (mut resumed, retried) = self.take_up(&mut state, update, true).await;
        // Their children may still be replayed too.
        resumed.extend(state.conversations.iter().filter(|(_, c)| c.recovering.as_ref()
            .is_some_and(|pending| !pending.adopted.is_empty())).map(|(id, _)| id.clone()));
        if let Ok(headers) = self.store.headers().await {
            self.wake_saved(&mut state, &resumed, &retried, headers).await;
        }
        loop {
            let deadline = state
                .idle
                .first()
                .map(|(at, _)| *at)
                .filter(|_| !state.closing);
            tokio::select! {
                _ = async {
                    match deadline {
                        Some(at) => timer_fires::sleep_until(Timer::AgentConversationExpiry, at).await,
                        None => std::future::pending().await,
                    }
                } => self.close_idle(&mut state).await,
                next = commands.recv() => {
                    let Some(command) = next else {
                        // (What waited for a busy conversation goes before the resident stops,
                        // and what that passed on.)
                        self.unpark_all(&mut state).await;
                        while !state.passed_on.is_empty() {
                            self.pass_on(&mut state).await;
                            self.unpark_all(&mut state).await;
                        }
                        break;
                    };
                    self.handle(&mut state, command).await;
                }
                prepared = state.preparations.join_next(), if !state.preparations.is_empty() => {
                    if let Some(Ok(prepared)) = prepared {
                        self.prepared(&mut state, prepared).await;
                    }
                }
                files = state.files.join_next(), if !state.files.is_empty() => {
                    if let Some(Ok((session, operation, result, reply))) = files {
                        self.files_ended(&mut state, session, operation, result, reply).await;
                    }
                }
                ended = state.turns.join_next(), if !state.turns.is_empty() => {
                    if let Some(Ok((session, result))) = ended {
                        self.turn_ended(&mut state, &session, result).await;
                    }
                }
            }
            self.pass_on(&mut state).await;
        }
    }

    /// What commands passed on (`State::passed_on`), in order. What each passes on in turn goes
    /// before the rest, as it would have from inside it.
    async fn pass_on(&self, state: &mut State) {
        while let Some(command) = state.passed_on.pop_front() {
            let rest = std::mem::take(&mut state.passed_on);
            self.handle(state, command).await;
            state.passed_on.extend(rest);
        }
    }

    /// `command` (`Service::handle`), then what it passes on: done with all of it before what
    /// comes next here. (After what was passed on before it, as that would have gone first.)
    async fn handle_now(&self, state: &mut State, command: Command) {
        self.pass_on(state).await;
        self.handle(state, command).await;
        self.pass_on(state).await;
    }

    /// `command` now; or, for a conversation another writer holds, once it's free, after what
    /// came for it before (in order: nothing lost, nothing twice). So the actor never waits on one
    /// conversation's lock, and no other conversation's commands wait meanwhile (#5604). A Stop
    /// stops its turn at once even so (`Service::stop_now`).
    /// (Looked at just before: a lock taken in between is waited for, as before.)
    async fn handle(&self, state: &mut State, command: Command) {
        // (Those that run other commands go from here, never inside one: `State::passed_on`.)
        let command = match command {
            Command::Free { session, wait, taken } => return self.unpark(state, &session, wait, taken).await,
            Command::HandOver { held, reply } => return self.hand_over_now(state, held, reply).await,
            command => command,
        };
        let Some((session, needs)) = command.conversation() else {
            return Box::pin(self.run_command(state, command)).await;
        };
        let session = session.to_owned();
        if state.conversations.get(&session).is_some_and(|c| c.recovery_failed && !c.retired)
            && matches!(&command, Command::Line(_) | Command::MoveProject { .. } | Command::Revert { .. } | Command::EditResend { .. })
            && !matches!(&command, Command::Line(line::Request::ArchiveIdle { .. }))
            && let Ok(Some(header)) = self.store.read(&session).await
            && self.recover_saved(&session, header.parent().is_some()).await.is_ok()
            && self.store.line_after_restart(&session).await.is_ok()
        {
            state.conversation(&session).recovery_failed = false;
            self.store.repair_when_needed([session.clone()]);
        }
        if state.conversations.get(&session).is_some_and(|c| c.recovering.is_some() || c.recovery_failed) {
            let failed = state.conversation(&session).recovery_failed;
            let busy = || if failed {
                io::Error::other("Kuvo couldn’t reopen this conversation. Check that its files are readable and try again.")
            } else {
                io::Error::new(ErrorKind::WouldBlock, "Kuvo is still recovering this conversation. Try again in a moment.")
            };
            match command {
                Command::MoveProject { reply, .. } | Command::Revert { reply, .. } | Command::EditResend { reply, .. } => {
                    let _ = reply.send(Err(busy()));
                    return;
                }
                Command::Line(line::Request::ArchiveIdle { .. }) => {}
                Command::Line(request) => {
                    line::forget_relay(state, &request);
                    request.while_unavailable(busy);
                    return;
                }
                _ => {}
            }
        }
        if self.goes_now(state, &session, needs).await {
            return Box::pin(self.run_command(state, command)).await;
        }
        match command {
            Command::Line(line::Request::Interrupt { session, resume: false, only, reply }) => {
                self.stop_now(state, session, only, reply).await;
            }
            command => self.park(state, &session, command),
        }
    }

    /// Whether a command for `session` that `needs` it goes now (`Service::handle`): nothing waits
    /// for it ahead, and no other writer holds it, unless only its turn is needed.
    async fn goes_now(&self, state: &State, session: &str, needs: Needs) -> bool {
        !state.parked.contains_key(session) && (needs == Needs::Turn || !self.store.busy(session).await)
    }

    /// `command` kept for after what waits for `session`; waited for off the actor, the first.
    fn park(&self, state: &mut State, session: &str, command: Command) {
        if let Some(parked) = state.parked.get_mut(session) {
            parked.commands.push_back(command);
            return;
        }
        state.parked_waits += 1;
        let wait = state.parked_waits;
        let commands = VecDeque::from([command]);
        state.parked.insert(session.to_owned(), Parked { commands, missed: 0, wait });
        self.until_free(session, wait);
    }

    /// `Command::Free` for `session` once no other writer holds it, or it's kept (or can't be
    /// looked at) a while.
    fn until_free(&self, session: &str, wait: u64) {
        let (store, commands, session) = (self.store.clone(), self.commands.clone(), session.to_owned());
        tokio::spawn(async move {
            let taken = store.until_free(&session).await;
            if let Some(commands) = commands.upgrade() {
                let _ = commands.send(Command::Free { session, wait, taken }).await;
            }
        });
    }

    /// What waited for `session`, in order, for as long as it's free. Kept from Kuvo all the
    /// while (`taken` false), what someone waits on is answered that it's busy, and the rest goes
    /// as it would. Taken again just as it was free, it's waited for again, `MISSES` times at
    /// most.
    async fn unpark(&self, state: &mut State, session: &str, wait: u64, taken: bool) {
        if !state.parked.get(session).is_some_and(|parked| parked.wait == wait) {
            return;
        }
        if !taken && let Some(parked) = state.parked.remove(session) {
            let kept = || {
                io::Error::new(ErrorKind::WouldBlock, "This conversation is busy: try again in a moment.")
            };
            let mut commands = VecDeque::new();
            for command in parked.commands {
                if let Command::Line(request) = &command {
                    line::forget_relay(state, request);
                }
                commands.extend(command.refused(kept));
            }
            state.parked.insert(session.to_owned(), Parked { commands, missed: MISSES, wait });
        }
        while let Some(parked) = state.parked.get_mut(session) {
            if parked.missed < MISSES && self.store.busy(session).await {
                parked.missed += 1;
                let wait = parked.wait;
                self.until_free(session, wait);
                return;
            }
            if !Box::pin(self.unpark_one(state, session)).await {
                return;
            }
        }
    }

    /// The first that waits for `session`, at once. While it goes, what waited after it is set
    /// aside: what it starts for the conversation goes now, as it would have, or waits ahead of
    /// those (for a `Command::Free` of its own). Whether the next can go now.
    async fn unpark_one(&self, state: &mut State, session: &str) -> bool {
        // (What was passed on before, first, as it would have gone.)
        self.pass_on(state).await;
        let Some(mut rest) = state.parked.remove(session) else {
            return false;
        };
        let Some(command) = rest.commands.pop_front() else {
            return false;
        };
        // (With what it passes on, as if from inside it.)
        Box::pin(self.run_command(state, command)).await;
        self.pass_on(state).await;
        if let Some(started) = state.parked.get_mut(session) {
            started.commands.extend(rest.commands);
            return false;
        }
        if rest.commands.is_empty() {
            return false;
        }
        state.parked.insert(session.to_owned(), rest);
        true
    }

    /// Everything that waited for a busy conversation, at once (each waiting its second for it,
    /// as every command once did): as the resident makes way or stops, nothing is left behind.
    async fn unpark_all(&self, state: &mut State) {
        while let Some(session) = state.parked.keys().next().cloned() {
            while Box::pin(self.unpark_one(state, &session)).await {}
        }
    }

    /// A Stop for a conversation another writer holds, or with commands waiting for it: its turn
    /// stops now, and what it takes back from the line, and lets go of, waits in its place
    /// (`Command::Stopped`), so what comes after still sees it done, and what follows the turn's
    /// end comes after it. Until then nothing starts there: what came before it (a message sent
    /// just before) waits in line, as after a Stop, rather than start a turn of its own.
    /// One for another turn than the one under way (`only`) does nothing here.
    async fn stop_now(&self, state: &mut State, session: String, only: Option<Vec<String>>, reply: Reply<line::Stopping>) {
        if state.conversation(&session).doing.is_past(only.as_deref()) {
            let _ = reply.send(Ok(line::Stopping::Nothing));
            return;
        }
        let editing = state.parked.get(&session).is_some_and(|parked| {
            parked.commands.iter().any(|command| matches!(command, Command::EditResend { .. }))
        });
        let refusal = self.line_refusal(state, &session).or_else(|| {
            editing.then(|| io::Error::new(ErrorKind::InvalidInput, "A message edit is under way."))
        });
        if let Some(refusal) = refusal {
            let _ = reply.send(Err(refusal));
            return;
        }
        self.park(state, &session, Command::Stopped { session: session.clone() });
        state.conversation(&session).stopped_ahead = true;
        let _ = reply.send(Ok(self.interrupt(state, &session, false).await));
    }

    /// In the session's folder, to put files back in it: its worktree comes back first where it was
    /// put away, and stays until this is dropped.
    async fn inside(&self, session: &str) -> io::Result<Option<kuvo_store::folders::Inside>> {
        let Some(folders) = self.folders.get() else { return Ok(None) };
        let header = self.store.read(session).await?;
        match header.as_ref().and_then(|header| header.directory()) {
            Some(directory) => folders.enter(std::path::Path::new(directory)).await.map(Some),
            None => Ok(None),
        }
    }

    async fn retire_menu(&self, state: &mut State, session: &str,
        read: &BTreeMap<String, session_menu::Read>) -> io::Result<bool> {
        let mut all = self.store.side_ids(session).await?;
        all.insert(session.to_owned());
        if state.closing || !all.iter().eq(read.keys()) {
            return Ok(false);
        }
        for (id, seen) in read {
            let conversation = state.conversations.get(id);
            let turn = conversation.and_then(|c| c.doing.turn()).map(str::to_owned);
            if conversation.is_some_and(|c| c.retired) || !self.store.as_seen(id, seen, turn).await? {
                return Ok(false);
            }
        }
        for id in read.keys() {
            state.disarm_idle(id);
            state.conversation(id).retired = true;
        }
        Ok(true)
    }

    /// `session` and its side chats retired together, if `sides` are all it has, none of them is
    /// at work and each is as it was when it was last changed then.
    async fn retire_idle(
        &self,
        state: &mut State,
        session: &str,
        updated: Option<u64>,
        sides: &BTreeMap<String, Option<u64>>,
        held: &BTreeSet<String>,
    ) -> io::Result<Option<BTreeSet<String>>> {
        if state.closing {
            return Ok(None);
        }
        if !self.store.side_ids(session).await?.iter().eq(sides.keys()) {
            return Ok(None);
        }
        let all = || std::iter::once((session, updated)).chain(sides.iter().map(|(id, updated)| (id.as_str(), *updated)));
        for (id, updated) in all() {
            // (Each read by itself: as it's on disk now.)
            let Some(header) = self.store.read(id).await? else {
                return Ok(None);
            };
            let now = header.shared_fields().get("time").and_then(|time| time["updated"].as_u64());
            if now != updated || held.contains(id) || self.at_work(state, id).await? {
                return Ok(None);
            }
        }
        let mut failed = BTreeSet::new();
        for (id, _) in all() {
            if state.conversation(id).recovery_failed { failed.insert(id.to_owned()); }
            state.disarm_idle(id);
            self.asks.forget_allowances(id);
            state.conversation(id).retired = true;
        }
        Ok(Some(failed))
    }

    /// Whether anything of `session` goes on, or waits to: its turn (one starting, or an earlier
    /// resident's), an edit, a subagent, a question, or a message in its line.
    async fn at_work(&self, state: &State, session: &str) -> io::Result<bool> {
        let conversation = state.conversations.get(session);
        Ok(state.parked.contains_key(session)
            || conversation.is_some_and(|conversation| {
                !matches!(conversation.doing, Doing::Idle)
                    || conversation.retired
                    || conversation.editing
                    || conversation.checking
                    || conversation.recovering.is_some()
                    || conversation.recovered.is_some()
                    || conversation.own.is_some()
                    || !conversation.handing.is_empty()
                    || !conversation.child_inputs.is_empty()
                    || !conversation.waiting_files.is_empty()
            })
            || !self.store.background().children_of(session).is_empty()
            || self.asks.pending().borrow().keys().any(|key| key.session == session)
            || (!conversation.is_some_and(|c| c.recovery_failed)
                && (self.store.open_turn(session).await?.is_some()
                    || self.store.line(session).await?.is_some_and(|line| !line.is_empty()))))
    }

    /// Why nothing may rewrite `session` or its place now, where a message in it waits for the
    /// person: it could go again, or get lost. (Not `edited`, which leaves with its edit, nor what
    /// `turn`, the one under way, was handed.)
    async fn unconfirmed_in(&self, session: &str, edited: Option<&str>, turn: Option<&str>) -> Option<io::Error> {
        let line = self.store.line(session).await.ok().flatten()?;
        let input = line.iter().find(|input| input.waits_for_person() && edited != Some(input.id.as_str())
            && turn != Some(input.handoff_turn()))?;
        let why = if input.card_answer.is_some() {
            "An answer here isn’t confirmed. Send it again first."
        } else {
            "A message here isn’t confirmed. Send it again or remove it first."
        };
        Some(io::Error::new(ErrorKind::WouldBlock, why))
    }

    /// `command`, now: one at a time, none inside another (`State::passed_on`).
    async fn run_command(&self, state: &mut State, command: Command) {
        debug_assert!(!state.running, "A command started inside another: pass it on (State::passed_on).");
        state.running = true;
        Box::pin(self.execute(state, command)).await;
        state.running = false;
    }

    async fn execute(&self, state: &mut State, command: Command) {
        match command {
            // (Never here: `Service::handle` runs them, outside any command.)
            command @ (Command::Free { .. } | Command::HandOver { .. }) => {
                state.passed_on.push_back(command);
            }
            Command::Stopped { session } => {
                // (As the Stop would have left it here: nothing goes by itself after it.)
                let conversation = state.conversation(&session);
                conversation.stopped_ahead = false;
                conversation.go = false;
                conversation.decline_own = true;
                if let Err(error) = self.stop_line(state, &session).await {
                    eprintln!("Kuvo could not take back what a Stop holds in {session}: {error}");
                }
            }
            // (Unless access came back meanwhile.)
            Command::Revoked { session } => self.revoked(&session).await,
            Command::Wake { session } => self.wake(state, &session).await,
            Command::BetweenTurns { session, waiting } => {
                if waiting.upgrade().is_some() {
                    state.conversation(&session).between_turns = waiting;
                    self.wake(state, &session).await;
                }
            }
            Command::RoutineAdmitted { session, input } => {
                if input.is_command_result() {
                    if state.conversation(&session).routine_stopped
                        || state.conversation(&session).retired
                    {
                        let id = input.id.clone();
                        let removed = self
                            .store
                            .edit_line(&session, move |line| {
                                let removed = line.take(&id).is_some();
                                (removed, removed)
                            })
                            .await
                            .ok()
                            .flatten()
                            .unwrap_or(false);
                        if removed {
                            let _ = self.events.send(InboxEvent::Cancelled {
                                session,
                                id: input.id,
                            });
                        }
                        return;
                    }
                    if let Ok(Some(line)) = self.store.line(&session).await
                        && let Some(waiting) = line.iter().find(|waiting| waiting.id == input.id)
                    {
                        let _ = self.events.send(InboxEvent::Enqueued {
                            session: session.clone(),
                            input: Box::new(waiting.clone()),
                        });
                    }
                    self.wake(state, &session).await;
                    return;
                }
                if let Some(at) = input.routine_at() {
                    self.arm_routine(state, &session, at);
                }
                if let Ok(Some(line)) = self.store.line(&session).await
                    && let Some(waiting) = line.iter().find(|waiting| waiting.id == input.id)
                {
                    let _ = self.events.send(InboxEvent::Enqueued {
                        session,
                        input: Box::new(waiting.clone()),
                    });
                }
            }
            Command::RoutineRetracted { session, id } => {
                let _ = self.events.send(InboxEvent::Cancelled {
                    session: session.clone(),
                    id,
                });
                // A timer could have selected the retracted input just before the write.
                // Look at the remaining routine line again instead of losing its deadline.
                self.arm_routine(state, &session, kuvo_store::now_ms_u64());
            }
            Command::RoutineDue { session, at } => {
                let conversation = state.conversation(&session);
                if conversation.routine_timer.as_ref().is_some_and(|timer| timer.at == at) {
                    conversation.routine_timer = None;
                    conversation.routine_ready = conversation.routine_ready.max(at);
                    if !conversation.routine_stopped {
                        self.wake(state, &session).await;
                    }
                }
            },
            Command::EditLeaseDue { session, id, until } => {
                if let Err(error) = self.edit_lease_due(state, &session, &id, until).await {
                    eprintln!("Kuvo could not release the edited message in {session}: {error}");
                }
            }
            Command::RoutineJudged { session, candidates, wake } => {
                self.routine_judged(state, &session, candidates, wake).await;
            },
            Command::GoOn { session, idle } => {
                if state.after_ends.contains_key(&session) {
                    self.follow_end(state, &session).await;
                } else {
                    Box::pin(self.advance(state, &session, None)).await;
                    if idle {
                        self.emit_idle(state, &session);
                    } else {
                        self.arm_idle(state, &session);
                    }
                }
            }
            Command::LookAgain { session } => self.look_again(state, session).await,
            Command::Started { session } => self.started_delivery(state, &session).await,
            Command::StartFailed { session } => self.start_failed(state, &session).await,
            Command::RentalRevoke { reply } => {
                let mut ids: BTreeSet<_> = state.conversations.keys().cloned().collect();
                ids.extend(self.store.background().child_ids());
                ids.extend(self.store.background().commands().into_iter().filter(|job| job.running).map(|job| job.session));
                for session in &ids {
                    // (Its turn stops now even if its line waits: access has ended. Its line as
                    // `Command::Revoked` would, here rather than inside this command.)
                    if self.goes_now(state, session, Needs::Free).await {
                        self.revoked(session).await;
                    } else {
                        self.park(state, session, Command::Revoked { session: session.clone() });
                    }
                    if let line::Stopping::Turn(turn) = self.interrupt(state, session, false).await {
                        tokio::spawn(async move { let _ = turn.interrupt().await; });
                    }
                    let conversation = state.conversation(session);
                    conversation.go = false;
                    let _ = self.stop_background(session, true).await;
                }
                for job in self.store.background().commands().into_iter().filter(|job| job.running) {
                    self.store.background().stop(&job.id).await;
                }
                let _ = reply.send(Ok(ids.into_iter().collect()));
            }
            Command::Turn { session, reply } => {
                let turn = state.conversations.get(&session).and_then(|conversation| conversation.doing.turn());
                let _ = reply.send(Ok(turn.map(str::to_owned)));
            }
            Command::ActiveTurns { reply } => {
                let mut active: BTreeSet<_> = state.conversations.iter()
                    .filter(|(_, conversation)| matches!(conversation.doing, Doing::Starting { .. } | Doing::Running(_) | Doing::Stopping(_)))
                    .map(|(session, _)| session.clone()).collect();
                active.extend(self.store.background().child_ids());
                let _ = reply.send(Ok(active));
            }
            Command::RentalBusy { reply } => {
                let busy = !state.preparations.is_empty() || !state.files.is_empty() || !state.turns.is_empty()
                    || state.conversations.values().any(|c| !matches!(c.doing, Doing::Idle)
                        || c.go || c.asked.is_some() || c.editing || c.checking || c.own.is_some()
                        || c.recovered.is_some() || !c.handing.is_empty()
                        || !c.child_inputs.is_empty() || !c.waiting_files.is_empty())
                    || !state.parked.is_empty()
                    || self.store.background().commands().iter().any(|job| job.running)
                    || !self.store.background().child_ids().is_empty();
                if busy {
                    let _ = reply.send(Ok(true));
                    return;
                }
                // (Every line read off the actor: one a client holds waits there, not here. What waits
                // for the person can wait for ever.)
                let left: BTreeMap<_, _> = state.conversations.iter().filter(|(_, c)| !c.left_to_person.is_empty())
                    .map(|(session, c)| (session.clone(), c.left_to_person.clone())).collect();
                let store = self.store.clone();
                tokio::spawn(async move {
                    let result = async {
                        for header in store.headers().await? {
                            if let Some((line, held, _)) = store.admitted_line(header.id()).await?
                                && line.iter().any(|input| !(input.waits_for_person() && left.get(header.id()).is_some_and(|left| left.contains(&input.id)))
                                    && (input.start_state.is_some() || input.steer_receipt.is_some()
                                        || ((input.send_now || input.held) && !held.contains(&input.id)))) {
                                return Ok(true);
                            }
                        }
                        Ok(false)
                    }.await;
                    let _ = reply.send(result);
                });
            }
            Command::MoveProject { session, arrival, directory, folders, reply } => {
                let closing = state.closing;
                let conversation = state.conversation(&session);
                if closing || conversation.retired || !matches!(conversation.doing, Doing::Idle)
                    || conversation.checking || !conversation.handing.is_empty()
                    || conversation.own.is_some()
                    || self.store.background().keeps_working(&session)
                {
                    let _ = reply.send(Err(io::Error::new(ErrorKind::WouldBlock,
                        "Wait until the conversation has finished working.")));
                    return;
                }
                if let Some(error) = self.unconfirmed_in(&session, None, None).await {
                    let _ = reply.send(Err(error));
                    return;
                }
                let conversation = state.conversation(&session);
                conversation.doing = Doing::Files;
                state.disarm_idle(&session);
                let store = self.store.clone();
                let roster = self.agents.roster();
                state.files.spawn(async move {
                    let result = async {
                        for entry in roster.all() {
                            if entry.agent.keeps_working(&session).await? {
                                return Err(io::Error::new(ErrorKind::WouldBlock,
                                    "Wait until the conversation has finished working."));
                            }
                        }
                        for entry in roster.all() {
                            entry.agent.close_thread(&session).await?;
                        }
                        store.place_project(&session, directory, folders,arrival).await
                            .map(|header| header.map(Value::Object).unwrap_or(Value::Null))
                    }.await;
                    (session, FileOperation::MovedProject, result, reply)
                });
            }
            Command::ToolAskSink { session, child, reply } => {
                let sink = state
                    .conversations
                    .get(&session)
                    .filter(|conversation| !conversation.retired)
                    .and_then(|conversation| match &conversation.doing {
                        Doing::Running(live) => live.turn.ask_sink(),
                        Doing::Idle if !state.closing => {
                            self.store.background().child_asks(&session, child.as_deref()?)
                        }
                        _ => None,
                    });
                let _ = reply.send(Ok(sink));
            }
            Command::Retire { session, reply } => {
                if matches!(state.conversation(&session).doing, Doing::Files)
                    || state
                        .conversation(&session)
                        .waiting_files
                        .iter()
                        .any(|command| matches!(command, Command::EditResend { .. }))
                {
                    state
                        .conversation(&session)
                        .waiting_files
                        .push(Command::Retire { session, reply });
                    return;
                }
                let c = state.conversation(&session);
                let recovering = c.recovery_wait.is_some() || c.recovery_failed;
                self.release_recovery(state, &session);
                state.disarm_idle(&session);
                self.asks.forget_allowances(&session);
                let conversation = state.conversation(&session);
                conversation.retired = true;
                conversation.waiting = None;
                let _ = reply.send(Ok((conversation.doing.live().cloned(), recovering)));
            }
            Command::RetireMenu { session, read, decided, reply } => {
                let go = self.retire_menu(state, &session, &read).await;
                decided(matches!(go, Ok(true)));
                let _ = reply.send(go);
            }
            Command::RetireIdle { session, updated, sides, held, decided, reply } => {
                let retired = self.retire_idle(state, &session, updated, &sides, &held).await;
                decided(matches!(retired, Ok(Some(_))));
                let _ = reply.send(retired);
            }
            Command::Release { session } => {
                if let Some(conversation) = state.conversations.get_mut(&session) {
                    conversation.retired = false;
                    if matches!(conversation.doing, Doing::Idle) {
                        state.conversations.remove(&session);
                    }
                }
            }
            Command::Revert {
                session,
                message,
                reply,
            } => {
                let closing = state.closing;
                let conversation = state.conversation(&session);
                if closing || conversation.retired {
                    let _ = reply.send(Err(io::ErrorKind::NotFound.into()));
                } else if matches!(conversation.doing, Doing::Files)
                    || conversation
                        .doing
                        .live()
                        .is_some_and(|live| live.turn.is_finishing())
                {
                    conversation.waiting_files.push(Command::Revert {
                        session,
                        message,
                        reply,
                    });
                } else if !matches!(conversation.doing, Doing::Idle) {
                    let _ = reply.send(Err(io::Error::new(
                        ErrorKind::InvalidInput,
                        "Stop the agent first.",
                    )));
                } else {
                    conversation.doing = Doing::Files;
                    let service = self.clone();
                    state.files.spawn(async move {
                        let operation = if message.is_some() {
                            FileOperation::Staged
                        } else {
                            FileOperation::Cleared
                        };
                        let result = async {
                            let _inside = service.inside(&session).await?;
                            if let Some(message) = message {
                                service.store.stage_revert(&session, &message).await
                            } else {
                                service.store.clear_revert(&session).await
                            }
                        }
                        .await;
                        (session, operation, result, reply)
                    });
                }
            }
            Command::EditResend {
                session,
                message,
                input,
                names,
                reply,
            } => {
                let closing = state.closing;
                let conversation = state.conversation(&session);
                if closing || conversation.retired {
                    let _ = reply.send(Err(ErrorKind::NotFound.into()));
                    return;
                }
                if conversation.editing
                    || conversation
                        .waiting_files
                        .iter()
                        .any(|command| matches!(command, Command::EditResend { .. }))
                {
                    let _ = reply.send(Err(io::Error::new(
                        ErrorKind::AlreadyExists,
                        "An edit is already under way.",
                    )));
                    return;
                }
                let preflight = async {
                    if self.store.edit_receipt(&session, &message, &input).await? {
                        return Ok(None);
                    }
                    if self.store.has_message(&session, &input.id).await?
                        || self
                            .store
                            .line(&session)
                            .await?
                            .is_some_and(|line| line.iter().any(|item| item.id == input.id))
                        || input.id == message
                    {
                        return Err(io::Error::new(
                            ErrorKind::InvalidInput,
                            "Give the replacement a new message ID.",
                        ));
                    }
                    self.store.check_editable(&session, &message, true).await?;
                    self.store
                        .check_edit_content(&session, &message, &input)
                        .await?;
                    let header = resolve_legacy_header(&self.store, &self.agents, &session)
                        .await?.ok_or(ErrorKind::NotFound)?;
                    let directory = PathBuf::from(header.directory().ok_or(ErrorKind::NotFound)?);
                    let (turn, _) = crate::turn_setup::turn_setup(
                        &self.settings.home,
                        directory.clone(),
                        &header.into_fields(),
                        &input.id,
                        TurnKind::Prompt(input.prompt()),
                    )?;
                    let provider =
                        Provider::of_model(&turn.model.provider).ok_or(ErrorKind::NotFound)?;
                    if self.agents.roster().find(&provider).is_none()
                        || self.signed_out(&turn.model.provider).await.is_some()
                    {
                        return Err(io::Error::new(
                            ErrorKind::PermissionDenied,
                            "The selected agent is not available.",
                        ));
                    }
                    Ok(Some(directory))
                }
                .await;
                let directory = match preflight {
                    Ok(Some(directory)) => directory,
                    Ok(None) => {
                        let _ = reply.send(self.store.edit_answer(&session, &input.id).await);
                        return;
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        return;
                    }
                };
                let conversation = state.conversation(&session);
                if !conversation.checking
                    && let Some(error) = self.unconfirmed_in(&session, Some(&message), conversation.doing.turn()).await
                {
                    let _ = reply.send(Err(error));
                    return;
                }
                // (What the turn under way has, it records as it's stopped.)
                let stops = conversation.doing.live().is_some();
                if conversation.checking
                    || !conversation.handing.is_empty()
                    || !conversation.child_inputs.is_empty()
                    || self
                        .store
                        .line(&session)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|line| line.iter().filter_map(|item| item.steer_receipt.as_ref())
                            .any(|receipt| !(stops && receipt.taken)))
                {
                    let _ = reply.send(Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        "Wait for the messages being delivered to settle.",
                    )));
                    return;
                }
                if !matches!(state.conversation(&session).doing, Doing::Idle) {
                    state
                        .conversation(&session)
                        .waiting_files
                        .push(Command::EditResend {
                            session: session.clone(),
                            message,
                            input,
                            names,
                            reply,
                        });
                    if let line::Stopping::Turn(turn) = self.interrupt(state, &session, false).await
                    {
                        tokio::spawn(async move {
                            let _ = turn.interrupt().await;
                        });
                    }
                    return;
                }
                let conversation = state.conversation(&session);
                conversation.doing = Doing::Files;
                conversation.editing = true;
                conversation.asked = None;
                conversation.behind_asked = None;
                let service = self.clone();
                state.files.spawn(async move {
                    let result = async {
                        if service.store.background().keeps_working(&session) {
                            return Err(io::Error::new(
                                ErrorKind::WouldBlock,
                                "Stop the agent's background work first.",
                            ));
                        }
                        for entry in service.agents.roster().all() {
                            if entry.agent.keeps_working(&session).await? {
                                return Err(io::Error::new(
                                    ErrorKind::WouldBlock,
                                    "Stop the agent's background work first.",
                                ));
                            }
                        }
                        for entry in service.agents.roster().all() {
                            entry.agent.close_thread(&session).await?;
                        }
                        let _inside = service.inside(&session).await?;
                        service
                            .store
                            .edit_resend(
                                &session,
                                &message,
                                (*input).clone(),
                                Some(service.agents.roster()),
                                Some(&names),
                            )
                            .await
                    }
                    .await;
                    // (What it keeps of the message it replaces goes with it.)
                    let (input, result) = match result {
                        Ok(accepted) => {
                            // (It's done, whatever its answer can say of it.)
                            let answer = service.store.edit_answer(&session, &accepted.id).await
                                .unwrap_or_else(|_| serde_json::json!({"id":accepted.id}));
                            (Box::new(accepted), Ok(answer))
                        }
                        Err(error) => (input, Err(error)),
                    };
                    (
                        session,
                        FileOperation::Edited {
                            message,
                            input,
                            directory,
                        },
                        result,
                        reply,
                    )
                });
            }
            Command::Line(request) => Box::pin(self.line_request(state, request)).await,
            Command::Steered(steered) => self.steered(state, *steered).await,
            Command::RetryAnswer { session, id, turn } => {
                self.retry_answer(state, &session, &id, &turn).await;
            }
            Command::ChildInputFinished { parent, id } => {
                if state
                    .conversations
                    .get_mut(&parent)
                    .is_some_and(|conversation| conversation.child_inputs.remove(&id))
                {
                    self.arm_idle(state, &parent);
                }
            }
            Command::MoveTurn { session, turn, reply } => {
                let selected = match &state.conversation(&session).doing {
                    Doing::Running(live) if live.id == turn && !live.compacting => Ok(Some(live.turn.clone())),
                    Doing::Idle => Ok(None),
                    _ => Err(io::Error::other("The session changed turns. Try the move again.")),
                };
                let _ = reply.send(selected);
            }
            Command::StepBoundary { session, turn } => self.step_boundary(state, &session, &turn).await,
            Command::WaitsForPerson { session } => self.waits_for_person(state, &session).await,
            // (One whose end was since followed, or replaced by a later end's, is let go of.)
            Command::AfterRestart { session } => {
                if state.conversation(&session).recovery == line::Recovery::Question {
                    Box::pin(self.after_restart(state, &session)).await;
                }
            }
            Command::AfterEnd { session, wait } => {
                if state.after_ends.get(&session).is_some_and(|(_, pending)| *pending == wait) {
                    self.follow_end(state, &session).await;
                }
            }
            Command::CheckSteers { session } => self.check_steers(state, session).await,
            Command::Reconciled {
                session,
                settled,
            } => self.reconciled(state, &session, settled).await,
            Command::TurnsAway { session, reply } => {
                let service = self.clone();
                tokio::spawn(async move {
                    let _ = reply.send(service.turns_away(&session).await);
                });
            }
            Command::Unsettled { session, reply } => {
                let conversation = state.conversation(&session);
                let _ = reply.send(Ok(conversation.checking.then(|| conversation.left_to_person.clone())));
            }
        }
    }

    /// `Command::Revoked`: `session`'s line given up, unless access came back meanwhile.
    async fn revoked(&self, session: &str) {
        if kuvo_os::rental::blocked() == Some(kuvo_os::rental::Blocked::Unpaid) {
            self.revoke_line(session).await;
        }
    }

    /// `Command::HandOver`, from `Service::handle`: what it runs first isn't inside a command.
    async fn hand_over_now(&self, state: &mut State, held: BTreeSet<String>, reply: Reply<Handover>) {
        // (What waits for a busy conversation, and what follows an end still waiting, go
        // first, as they would have at once.)
        self.unpark_all(state).await;
        for session in state.after_ends.keys().cloned().collect::<Vec<_>>() {
            self.follow_end(state, &session).await;
        }
        if state.files.is_empty() {
            let _ = reply.send(Ok(self.hand_over(state, &held).await));
        } else {
            // An Undo or Redo already changing files finishes before replacement.
            state.closing = true;
            state.handover_waiting.push((held, reply));
        }
    }

    /// Fence a switch while admitting a turn, before changing its queue.
    fn admit_turn(&self) -> io::Result<Option<(kuvo_os::rental::Permit, kuvo_store::locks::FileLock)>> {
        let permit = kuvo_os::rental::enter().map_err(|_| ErrorKind::WouldBlock)?;
        permit.map(|permit| kuvo_store::rental::turn(&self.settings.home).map(|lock| (permit, lock))).transpose()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_start(
        &self,
        state: &mut State,
        session: String,
        input: TurnInput,
        policy: Policy,
        note: Option<crate::inbox::RowDetails>,
        shown: Option<Prompt>,
        replay_from: u64,
    ) {
        state.disarm_idle(&session);
        // (Its own end follows this turn.)
        state.after_ends.remove(&session);
        let conversation = state.conversation(&session);
        // (From here on it's this turn's end that says what goes next, or that it couldn't start.)
        conversation.part_waits = None;
        conversation.opencode |= Provider::of_model(&input.model.provider)
            .is_some_and(|provider| provider.kind == crate::accounts::AgentKind::OpenCode);
        if !matches!(input.kind, TurnKind::AgentStarted) {
            conversation.decline_own = false;
            conversation.routine_stopped = false;
        }
        conversation.asked = None;
        conversation.behind_asked = None;
        conversation.recovery = line::Recovery::None;
        conversation.switching = None;
        conversation.goes_on = false;
        conversation.doing = Doing::Starting {
            stop: input.start_cancel.clone(),
            id: input.id.clone(),
            provider: input.model.provider.clone(),
        };
        let remembered = self.asks.remembered(&session);
        let service = self.clone();
        // Take the turn's own lock before the admission permit can go out of scope.
        let rental = kuvo_os::rental::wake_stamp()
            .map(|_| kuvo_store::rental::turn(&self.settings.home).map(Arc::new))
            .transpose();
        state.preparations.spawn(async move {
            let outcome = service
                .begin(
                    &session,
                    input,
                    policy,
                    remembered,
                    note,
                    shown,
                    replay_from,
                    rental,
                )
                .await;
            (session, outcome)
        });
    }

    async fn prepared(&self, state: &mut State, prepared: Prepared) {
        let (session, outcome) = prepared;
        let conversation = state.conversation(&session);
        let stop = kuvo_os::rental::blocked() == Some(kuvo_os::rental::Blocked::Unpaid)
            || matches!(&conversation.doing, Doing::Starting { stop, .. } if stop.is_cancelled());
        let retired = conversation.retired;
        let live = match outcome {
            Ok(live) if retired => {
                // Deleted while it started: stop it rather than run it.
                let turn = live.turn.clone();
                tokio::spawn(async move {
                    let _ = turn.interrupt().await;
                });
                return self.not_started(state, &session).await;
            }
            Ok(live) => live,
            // (What becomes of its message waits for a busy conversation.)
            Err(_) => return Box::pin(self.handle(state, Command::StartFailed { session })).await,
        };
        let (turn, id) = (live.turn.clone(), live.id.clone());
        if state.closing {
            turn.close_retries();
        }
        state.conversation(&session).doing = if stop {
            let stopping = turn.clone();
            tokio::spawn(async move {
                let _ = stopping.interrupt().await;
            });
            Doing::Stopping(live)
        } else {
            Doing::Running(live)
        };
        if let Some(model) = state.conversation(&session).switching.take() {
            turn.switch_to(model);
        }
        let ended = session.clone();
        state
            .turns
            .spawn(async move { (ended, turn.finished().await) });
        self.publish(state);
        let goes_on = std::mem::take(&mut state.conversation(&session).goes_on);
        let _ = self.events.send(InboxEvent::Started {
            session: session.clone(),
            turn: id,
            at: kuvo_store::now_ms(),
            goes_on,
        });
        // (What was steered meanwhile waits for a busy conversation, before its steps.)
        Box::pin(self.handle(state, Command::Started { session })).await;
    }

    /// A turn that failed to start (`Command::StartFailed`): its message leaves the line if its
    /// row was written as it failed, or is held there; then it ends as a failed one.
    async fn start_failed(&self, state: &mut State, session: &str) {
        if let Doing::Starting { id, .. } = &state.conversation(session).doing {
            let id = id.clone();
            let written = self.store.has_message(session, &id).await.unwrap_or(false);
            let line = self.store.line(session).await;
            if written && let Ok(Some(line)) = line
                && !line.iter().any(|input| input.id == id && input.start_state.is_some()) {
                // (Its row was written as its turn failed to start: it's in its conversation.)
                let row = line.iter().find(|input| input.id == id).map_or(Value::Null, |input| input.row());
                let _ = self.leave_line(session, &id, row, crate::inbox::Left::Began).await;
            } else {
                let _ = self
                    .store
                    .edit_line(session, move |line| {
                        if let Some(input) = line.inputs.iter_mut().find(|input| input.id == id) {
                            let changed = !input.held;
                            input.held = true;
                            return ((), changed);
                        }
                        ((), false)
                    })
                    .await;
            }
        }
        self.not_started(state, session).await;
    }

    /// A turn that never started ends as a failed one: what waits goes on.
    async fn not_started(&self, state: &mut State, session: &str) {
        let conversation = state.conversation(session);
        conversation.doing = Doing::Idle;
        if let Some(recovered) = conversation.recovered.take() {
            update::stopped_restoring(&self.restoring, session);
            self.let_go(recovered);
        }
        if !state.conversation(session).retired {
            self.settle_relays(state, session, None).await;
            // (Passed on: this can be inside `Command::StartFailed`. Next, in this order.)
            let waiting = std::mem::take(&mut state.conversation(session).waiting_files);
            state.passed_on.extend(waiting);
            // (After those, if they wait for a busy conversation.)
            let session = session.to_owned();
            state.passed_on.push_back(Command::GoOn { session, idle: true });
        }
    }

    async fn files_ended(
        &self,
        state: &mut State,
        session: String,
        operation: FileOperation,
        result: io::Result<Value>,
        reply: Reply<Value>,
    ) {
        let conversation = state.conversation(&session);
        conversation.doing = Doing::Idle;
        conversation.editing = false;
        let waiting = std::mem::take(&mut conversation.waiting_files);
        match operation {
            FileOperation::MovedProject => {
                if let Ok(Value::Object(header)) = &result {
                    self.store.selection_changed(&session);
                    self.asks.forget_allowances(&session);
                    self.agents.feed().emit_from("session.metadata.updated",
                        serde_json::json!({"sessionID":session}),
                        header.get("location").and_then(|loc| loc["directory"].as_str()).map(str::to_owned));
                }
            }
            FileOperation::Edited {
                message,
                input,
                directory,
            } => {
                if result.is_ok() {
                    let conversation = state.conversation(&session);
                    conversation.own = None;
                    self.agents.feed().emit_from(
                        "session.revert.committed",
                        serde_json::json!({"sessionID":session,"to":message}),
                        Some(directory.to_string_lossy().into_owned()),
                    );
                    let _ = self.events.send(InboxEvent::Enqueued {
                        session: session.clone(),
                        input,
                    });
                    Box::pin(self.handle_now(state, Command::Wake { session: session.clone() })).await;
                } else if self.store.edit_pending(&session) {
                    // Block new work until recovery succeeds, but keep confirmed deletion available.
                    state.conversation(&session).recovery_failed = true;
                }
            }
            operation => {
                if let Ok(value) = &result {
                    let directory = self
                        .store
                        .read(&session)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|header| header.directory().map(str::to_owned));
                    let (kind, data) = if matches!(operation, FileOperation::Staged) {
                        (
                            "session.revert.staged",
                            serde_json::json!({"sessionID":session,"revert":value}),
                        )
                    } else {
                        (
                            "session.revert.cleared",
                            serde_json::json!({"sessionID":session}),
                        )
                    };
                    self.agents.feed().emit_from(kind, data, directory);
                }
            }
        }
        let _ = reply.send(result);
        for command in waiting {
            Box::pin(self.handle_now(state, command)).await;
        }
        if state.files.is_empty() && !state.handover_waiting.is_empty() {
            self.unpark_all(state).await;
            for (held, reply) in std::mem::take(&mut state.handover_waiting) {
                let _ = reply.send(Ok(self.hand_over(state, &held).await));
            }
        }
        // (What follows waits for a busy conversation, after what came for it before.)
        Box::pin(self.handle(state, Command::GoOn { session, idle: false })).await;
    }

    async fn turn_ended(
        &self,
        state: &mut State,
        session: &str,
        result: io::Result<Option<Outcome>>,
    ) {
        // (What a bot wrote in its memory in this turn is its own: not said back to it.)
        let failed = matches!(
            result,
            Err(_) | Ok(Some(Outcome::Failed(_) | Outcome::AgentExited(_)))
        );
        let done = matches!(result, Ok(Some(Outcome::Succeeded)));
        if let Err(error) = self.store.memory_at_end(session, &self.settings.home, failed, done).await {
            eprintln!("Kuvo could not note the bot's memory in {session}: {error}");
        }
        let conversation = state.conversation(session);
        let live = conversation.doing.live().cloned();
        if let Some(live) = &live
            && !live.compacting
        {
            let model = &live.turn.control().model.provider;
            let run = self.settings.home.join("run");
            if let Ok(Some(outcome)) = &result {
                note_plan(&run, model, outcome, self.agents.feed());
            }
            if crate::accounts::Provider::of_model(model)
                .is_some_and(|provider| provider.kind != crate::accounts::AgentKind::OpenCode)
            {
                self.limits.finished(model);
            }
        }
        let stopped = matches!(conversation.doing, Doing::Stopping(_));
        let resuming = stopped && conversation.go;
        let turn = conversation.doing.turn().map(str::to_owned);
        conversation.doing = Doing::Idle;
        if let Some(recovered) = conversation.recovered.take() {
            update::stopped_restoring(&self.restoring, session);
            if result.is_err() {
                self.let_go(recovered);
            }
        }
        self.publish(state);
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                eprintln!("Kuvo could not finish coding-agent session {session}: {error}");
                let provider = live.as_ref().map(|live| live.turn.control().model.provider.clone());
                Some(Outcome::Failed(crate::session::TurnError::starting(provider.as_deref().unwrap_or(""), &error)))
            }
        };
        // Noted before it's said, one end at a time: whoever missed the saying finds it by its
        // number (`crate::sequence`). In this computer's own list, which only this actor writes,
        // not on the conversation: a client writing a conversation's header holds no turn's end,
        // this one's or another's, and no number travels with a conversation (#5596).
        let sequence = self.ends.lock().await.note(session).await;
        // An interrupted background follow-up isn't a Stop. Keep the real
        // outcome, but let the next message start, including due reports.
        let interrupted_followup = !stopped && matches!(outcome, Some(Outcome::Interrupted))
            && live.as_ref().is_some_and(|turn| turn.agent_started);
        let _ = self.events.send(InboxEvent::Ended {
            session: session.to_owned(),
            outcome: outcome.clone(),
            stopped,
            resuming,
            interrupted_followup,
            turn,
            sequence,
        });
        let succeeded = !stopped && matches!(outcome, Some(Outcome::Succeeded));
        let conversation = state.conversation(session);
        if conversation.retired {
            return;
        }
        self.settle_relays(state, session, live.as_ref()).await;
        let asked = live.as_ref().is_some_and(|live| {
            !live.compacting
                && crate::accounts::Provider::of_model(&live.turn.control().model.provider)
                    .is_some_and(|provider| {
                        crate::session_view::asked_at_limit(provider.kind)
                            && self
                                .agents
                                .roster()
                                .find(&provider)
                                .is_some_and(|entry| entry.agent.compacts())
                    })
        });
        if succeeded && asked {
            state.summarize_after.insert(session.to_owned());
        }
        for command in std::mem::take(&mut state.conversation(session).waiting_files) {
            self.handle_now(state, command).await;
        }
        self.after_end(state, session, succeeded || interrupted_followup).await;
    }

    /// What follows a turn's end: the next in its line, or its conversation idle. Not while a
    /// client holds the conversation (writing it): the line can't be read until it's done, and
    /// every conversation's commands, their turns' ends among them, would wait meanwhile (up to a
    /// second). Then it follows once the conversation is free, after what came for it before
    /// (`Command::AfterEnd`, through `Service::handle`).
    /// Kept in `State::after_ends` meanwhile: followed once it's free, before a handover, or as a
    /// change to its files ends; let go of if a turn starts in it first.
    async fn after_end(&self, state: &mut State, session: &str, advance: bool) {
        state.after_end_waits += 1;
        let wait = state.after_end_waits;
        state.after_ends.insert(session.to_owned(), (advance, wait));
        let session = session.to_owned();
        Box::pin(self.handle(state, Command::AfterEnd { session, wait })).await;
    }

    /// What follows a turn's end that's still waiting in `session`, if one is. Not while its files
    /// change (a move): that follows it as it ends.
    async fn follow_end(&self, state: &mut State, session: &str) {
        if matches!(state.conversation(session).doing, Doing::Files) {
            return;
        }
        let Some((advance, _)) = state.after_ends.remove(session) else { return };
        let summarize = state.summarize_after.remove(session);
        if !state.conversation(session).retired {
            // (First in line, ahead of the next message.)
            if summarize && advance {
                self.summarize_when_full(state, session).await;
            }
            Box::pin(self.advance(state, session, Some(advance))).await;
            self.emit_idle(state, session);
        }
    }

    fn arm_idle(&self, state: &mut State, session: &str) {
        let conversation = state.conversation(session);
        if !conversation.retired && matches!(conversation.doing, Doing::Idle) {
            let duration = if conversation.opencode {
                self.idle_close.min(OPENCODE_IDLE_CLOSE)
            } else {
                self.idle_close
            };
            state.disarm_idle(session);
            let at = Instant::now() + duration;
            state.conversation(session).idle_at = Some(at);
            state.idle.insert((at, session.to_owned()));
        }
    }

    async fn close_idle(&self, state: &mut State) {
        // Return to the command loop between deadlines, even if many expire together.
        let Some((_, session)) = state.idle.pop_first() else {
            return;
        };
        let conversation = state.conversation(&session);
        conversation.idle_at = None;
        if conversation.retired || !matches!(conversation.doing, Doing::Idle) {
            return;
        }
        if conversation.checking
            || !conversation.handing.is_empty()
            || !conversation.child_inputs.is_empty()
            || self.store.background().keeps_working(&session)
        {
            self.arm_idle(state, &session);
            return;
        }
        let roster = self.agents.roster();
        for entry in roster.all() {
            if entry.agent.keeps_working(&session).await.unwrap_or(true) {
                self.arm_idle(state, &session);
                return;
            }
        }
        if self.store.background().keeps_working(&session) {
            self.arm_idle(state, &session);
            return;
        }
        let outcomes = futures_util::future::join_all(
            roster
                .all()
                .iter()
                .map(|entry| entry.agent.close_thread(&session)),
        )
        .await;
        if outcomes.iter().all(Result::is_ok) {
            state.conversation(&session).opencode = false;
        }
        for error in outcomes.into_iter().filter_map(Result::err) {
            eprintln!("Kuvo could not close idle conversation {session}: {error}");
        }
    }

    fn emit_idle(&self, state: &mut State, session: &str) {
        self.arm_idle(state, session);
        let conversation = state.conversation(session);
        // (Where the box is asked, its answer may start the next turn at once: said after it.)
        if matches!(conversation.doing, Doing::Idle) && conversation.asked.is_none() {
            let _ = self.events.send(InboxEvent::Idle {
                session: session.to_owned(),
            });
        }
    }

    fn publish(&self, state: &State) {
        let turns: BTreeMap<String, String> = state
            .conversations
            .iter()
            .filter_map(|(session, conversation)| Some((session.clone(), conversation.doing.live()?.id.clone())))
            .collect();
        let running = turns.keys().cloned().collect();
        // (First, so a conversation seen running has its turn.)
        self.turn_ids.send_replace(Arc::new(turns));
        self.identities.send_replace(Arc::new(running));
    }

    /// The agent's name, when its account is installed and signed out of: as it was last known,
    /// and asked anew (signed in a moment ago, in Terminal say, it goes). At most 10 s each.
    async fn signed_out(&self, provider: &str) -> Option<&'static str> {
        let parsed = Provider::of_model(provider)?;
        let roster = self.agents.roster();
        let entry = roster.find(&parsed)?.clone();
        let out = |status: Option<Result<crate::account_check::AccountStatus, _>>| matches!(status, Some(Ok(status)) if status.installed && !status.signed_in && !status.unchecked);
        let within = Duration::from_secs(10);
        if !out(tokio::time::timeout(within, entry.status(false)).await.ok()) {
            return None;
        }
        out(tokio::time::timeout(within, entry.status(true)).await.ok())
            .then(|| parsed.kind.display_name())
    }

    async fn thread(&self, session: &str, provider: &str) -> io::Result<Arc<dyn Thread>> {
        self.open_for(session, provider, None).await
    }

    async fn open_for(
        &self,
        session: &str,
        provider: &str,
        request: Option<(&str, &str)>,
    ) -> io::Result<Arc<dyn Thread>> {
        let parsed = Provider::of_model(provider).ok_or_else(|| {
            let why = if Provider::retired(provider) { RETIRED } else { "Choose a coding-agent model." };
            io::Error::new(ErrorKind::InvalidInput, why)
        })?;
        let roster = self.agents.roster();
        let entry = roster.find(&parsed).ok_or_else(|| {
            io::Error::new(ErrorKind::NotFound, "That coding-agent account isn't here.")
        })?;
        if entry.account.pending_sign_in {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Finish signing in to this account first.",
            ));
        }
        let mut context = self
            .store
            .context(session, provider)
            .await?
            .ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, "That coding-agent session isn't here.")
            })?;
        if let Some((prompt, model)) = request
            && !context.state.is_empty()
            && !self.store.background().keeps_working(session)
            && self
                .store
                .prefer_fresh(
                    session,
                    provider,
                    prompt,
                    entry.known_window(model).await,
                    kuvo_store::now_ms_u64(),
                )
                .await
                .unwrap_or(false)
            && !entry.agent.keeps_working(session).await.unwrap_or(true)
        {
            // Evict the idle adapter too. Leave the durable state intact
            // until the adapter actually obtains its replacement.
            entry.agent.close_thread(session).await?;
            context.state.clear();
        }
        self.agents.look_again(Some(parsed.kind)).await;
        entry.agent.open_thread(context).await
    }

    async fn make_attempt(
        &self,
        session: &str,
        mut input: TurnInput,
        policy: Policy,
        remembered: watch::Sender<Vec<Allowance>>,
        why: Again,
    ) -> io::Result<crate::turn_runtime::Attempt> {
        // A held turn taken up by this resident has no Prompt in its input.
        // If it loses its process too, reconstruct the original request and
        // attachments for the native fallback that cannot resume that thread.
        if let TurnKind::Prompt(prompt) = &mut input.kind
            && prompt.id != input.id
            && Again::original(&prompt.text).is_none()
            && let Some(open) = self.store.open_turn_for(session, &input.id).await?
        {
            let files = open.start["files"].as_array().into_iter().flatten()
                .filter_map(crate::session_store::sent_file).collect();
            let original = Input::new(
                input.id.clone(),
                open.start["text"].as_str().unwrap_or_default().into(),
                files,
                Delivery::Steer,
            ).prompt();
            prompt.text = why.asks(Some(&original.text));
            prompt.files = original.files;
        }
        let request = match &input.kind {
            TurnKind::Prompt(prompt) if prompt.id == input.id => Some((prompt.id.as_str(), input.model.id.as_str())),
            _ => None,
        };
        let thread = self.open_for(session, &input.model.provider, request).await?;
        let rules = Arc::new(TurnRules {
            settings: self.settings.clone(),
            current: policy,
            plan: input.plan,
            thread: thread.clone(),
            remembered,
            store: self.store.clone(),
            session: session.into(),
        });
        input.permissions = if rules.approves_all().await {
            PermissionMode::ApproveAll
        } else {
            PermissionMode::AskFirst
        };
        let asks = self.asks.for_turn(session.into(), input.id.clone());
        let provider = input.model.provider.clone();
        let (mut sink, writes) = ResidentSink::channel(
            session.into(),
            provider,
            self.store.clone(),
            Some(self.agents.roster()),
            asks,
            Some(self.agents.feed().clone()),
            self.agents.subagents().cloned(),
            rules.clone(),
        );
        if let TurnKind::Prompt(prompt) = &input.kind
            && prompt.id != input.id
        {
            ResidentSink::anchor_recovery(&mut sink, &prompt.id, &input.id, why);
        }
        Ok(crate::turn_runtime::Attempt {
            thread,
            input,
            sink,
            writes,
        })
    }

    /// Whether no turn can begin in `session` now: its folder is gone (and no worktree
    /// that it brings back), or its agent can't be used.
    async fn turns_away(&self, session: &str) -> io::Result<bool> {
        let header = self.store.read(session).await?.ok_or(ErrorKind::NotFound)?;
        let folder = header.directory().map(PathBuf::from).ok_or(ErrorKind::NotFound)?;
        let folders = self.folders.get().cloned();
        let here = tokio::task::spawn_blocking(move || folder.is_dir() || folders.is_some_and(|folders| folders.could_come_back(&folder)));
        // (A disk that doesn't answer isn't there.)
        if !tokio::time::timeout(Duration::from_secs(5), here).await.is_ok_and(|here| here.unwrap_or(false)) {
            return Ok(true);
        }
        let provider = header.shared_fields().get("model").and_then(|model| model["providerID"].as_str()).unwrap_or_default();
        Ok(self.unusable(provider).await.is_some())
    }

    /// Why no turn can run on `provider` now, if none can: its kind, and in words.
    async fn unusable(&self, provider: &str) -> Option<(&'static str, String)> {
        if Provider::retired(provider) {
            // (Its composer says the same and offers the picker: this is for what a bot, a wake-up
            // or an older app sends it.)
            return Some(("agent", RETIRED.to_owned()));
        }
        if let Some(kind) = Provider::of_model(provider).map(|provider| provider.kind).filter(|kind| self.agents.removed().has(*kind)) {
            // Its agent removed from this computer: added back from Accounts first (#993).
            return Some((
                "removed",
                format!("{} was removed from this computer: add it back in Accounts to go on with this conversation.", kind.display_name()),
            ));
        }
        let name = self.signed_out(provider).await?;
        // (Each computer signs in on its own: the one it runs on is named.)
        let computer = match self.computer.trim() {
            "" => "this computer",
            name => name,
        };
        Some((
            "signin",
            format!("{name} isn’t signed in on {computer}. Sign in there in Accounts or choose another model."),
        ))
    }

    async fn capture_snapshot(
        &self,
        session: &str,
        input: &TurnInput,
        directory: &std::path::Path,
    ) -> crate::session_store::TurnSnapshots {
        let _step = kuvo_telemetry::steps::step("kuvo_agents::session_runs::capture_snapshot");
        let marks = match &input.kind {
            kind if matches!(kind, TurnKind::AgentStarted)
                || matches!(kind, TurnKind::Prompt(prompt) if !prompt.synthetic) =>
            {
                if let Err(error) = self.store.keep_memory(session, vec![input.id.clone()]).await {
                    eprintln!("Kuvo could not note a bot's memory: {error}");
                }
                match self
                    .store
                    .snapshot_start(session, &input.id, &directory)
                    .await
                {
                    Ok(true) => vec![input.id.clone()],
                    Ok(false) => vec![],
                    Err(error) => {
                        eprintln!("Kuvo could not note the repository snapshot: {error}");
                        vec![]
                    }
                }
            }
            kind if matches!(kind, TurnKind::Recover { .. }) || input.is_retry() => {
                self.store.open_snapshots(session).await.unwrap_or_default()
            }
            _ => vec![],
        };
        crate::session_store::TurnSnapshots::new(directory.to_owned(), marks)
    }

    async fn begin(
        &self,
        session: &str,
        mut input: TurnInput,
        mut policy: Policy,
        remembered: watch::Sender<Vec<Allowance>>,
        note: Option<crate::inbox::RowDetails>,
        shown: Option<Prompt>,
        replay_from: u64,
        rental: io::Result<Option<Arc<kuvo_store::locks::FileLock>>>,
    ) -> io::Result<Live> {
        let rental = rental?;
        let _step = kuvo_telemetry::steps::step("kuvo_agents::session_runs::begin");
        let agent = if input.plan { "plan" } else { "build" };
        // (A retry an earlier resident left: its turn is under way in the conversation.)
        let retry = input.is_retry();
        self.store.own_settled(session).await;
        let header = self.store.read(session).await?.ok_or(ErrorKind::NotFound)?;
        let directory = header
            .directory()
            .map(PathBuf::from)
            .ok_or(ErrorKind::NotFound)?;
        policy.own_skills = crate::bot_memory::skills_folder(&self.settings.home, session, header.shared_fields());
        if matches!(&input.kind, TurnKind::Prompt(prompt) if !prompt.synthetic)
            && header
                .into_fields()
                .get("revert")
                .is_some_and(|value| !value.is_null())
        {
            // Close the old holders before durably preparing native rewind.
            let roster = self.agents.roster();
            for entry in roster.all() {
                entry.agent.close_thread(session).await?;
            }
            if let Some(cut) = self.store.commit_revert(session, roster).await? {
                self.agents.feed().emit_from(
                    "session.revert.committed",
                    serde_json::json!({"sessionID":session,"to":cut}),
                    Some(directory.to_string_lossy().into_owned()),
                );
            }
        }
        // Its folder gone, or its account signed out of: said at once, rather than fail only after
        // its agent started and tried. (A turn taken up goes on where it is.)
        let fresh = !matches!(
            input.kind,
            TurnKind::Recover { .. } | TurnKind::AgentStarted
        );
        let (inside, not_back) = match self.folders.get() {
            Some(folders) => match folders.enter(&directory).await {
                Ok(inside) => (Some(Arc::new(inside)), None),
                Err(error) => (None, Some(error.to_string())),
            },
            None => (None, None),
        };
        if fresh && inside.is_some() {
            // (Its worktree can have come back just now, with something to say about it.)
            input.instructions = line::with_yours(&self.settings.home, self.store.instructions(session, &self.settings.home).await.unwrap_or_default());
        }
        let folder_here = tokio::fs::metadata(&directory)
            .await
            .is_ok_and(|found| found.is_dir());
        let turned_away = if !fresh {
            None
        } else if let Some(why) = not_back {
            Some(("folder", ErrorKind::NotFound, why))
        } else if !folder_here {
            Some((
                "folder",
                ErrorKind::NotFound,
                format!(
                    "This session's folder {} no longer exists. Put the folder back, or start a new session in another folder.",
                    directory.display()
                ),
            ))
        } else {
            self.unusable(&input.model.provider).await.map(|(kind, message)| (kind, ErrorKind::PermissionDenied, message))
        };
        if let Some((kind, why, message)) = turned_away {
            if shown.is_some() || retry {
                let error = crate::session::TurnError {
                    kind: kind.into(),
                    message: message.clone(),
                    status: None,
                    limit: None,
                };
                let _ = crate::turn_projection::record_turned_away(
                    self.store.clone(),
                    session.into(),
                    agent.into(),
                    &input,
                    shown.as_ref(),
                    note,
                    error,
                )
                .await;
            }
            return Err(io::Error::new(why, message));
        }
        let cwd = directory.to_string_lossy().into_owned();
        policy.directory = directory.clone();
        policy.own_folders.extend([
            self.settings.home.join("agents"),
            self.settings.home.join("tmp"),
        ]);
        // (What was attached for it is its to open: asked about only where its own rules say so.)
        let attached = crate::permissions::external_directory_pattern(&self.settings.home.join("attachments").join(session));
        policy.agent_rules.push(crate::permissions::Rule::new("external_directory", attached, crate::permissions::Effect::Allow));
        // (Its row as written: what's said delivered carries it.)
        let row = shown.as_ref().map_or(Value::Null, |shown| {
            let mut row = crate::turn_projection::user(shown);
            if let Some(note) = &note {
                note.apply(&mut row);
            }
            row
        });
        let reopen: crate::turn_runtime::Reopen = {
            let service = self.clone();
            let session = session.to_owned();
            let policy = policy.clone();
            let remembered = remembered.clone();
            Box::new(move |input, why| {
                let (service, session, policy, remembered) =
                    (service.clone(), session.clone(), policy.clone(), remembered.clone());
                Box::pin(async move {
                    if why == Again::Switched
                        && let Some((_, message)) = service.unusable(&input.model.provider).await
                    {
                        return Err(io::Error::new(ErrorKind::PermissionDenied, message));
                    }
                    service.settle_between(&session).await;
                    service.make_attempt(&session, input, policy, remembered, why).await
                })
            })
        };
        // (One an earlier resident left as it was put on another model goes on there.)
        let why = match &input.kind {
            TurnKind::Prompt(prompt) if prompt.text == crate::session::SWITCH_CARRY_ON => Again::Switched,
            _ => Again::Process,
        };
        let attempt = match self
            .make_attempt(session, input.clone(), policy, remembered, why)
            .await
        {
            Ok(attempt) => attempt,
            Err(error) => {
                if shown.is_some() || retry || matches!(input.kind, TurnKind::Recover { .. }) {
                    let recorded = record_failed_start(
                        self.store.clone(),
                        session.into(),
                        agent.into(),
                        &input,
                        shown.as_ref(),
                        note,
                        &error,
                        replay_from,
                    )
                    .await;
                    // (One its agent began is in no line to leave as its start fails: it's
                    // in its conversation now, and said so.)
                    if recorded.is_ok() && matches!(input.kind, TurnKind::AgentStarted) {
                        self.delivered(session, &input.id, row).await;
                    }
                }
                return Err(error);
            }
        };
        let input = &attempt.input;
        let writer = Projection::start_at(
            self.store.clone(),
            session.into(),
            agent.into(),
            &input,
            shown.as_ref(),
            note,
            replay_from,
        )
        .await?
        .with_limits(self.limits.clone())
        .telling(self.tell(session));
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("start-shown");
        #[cfg(debug_assertions)]
        if std::env::var("KUVO_TEST_PAUSE_SNAPSHOT").as_deref() == Ok(input.id.as_str())
            && std::env::var("KUVO_TEST_SEND_STOP").as_deref() == Ok("start-stopped")
        {
            // The crash test ends the process in Stop. Keep the snapshot
            // blocked so leave_line cannot save the request for it.
            eprintln!("Waiting for Stop during snapshot");
            std::future::pending::<()>().await;
        }
        // The row is staged, but the agent hasn't received the prompt.
        // Settle the before mark before telling the user row's editability.
        let snapshots = self.capture_snapshot(session, input, &directory).await;
        let pending_start = if matches!(input.kind, TurnKind::Prompt(_) | TurnKind::Recover { .. }) {
            self.store.line(session).await?.and_then(|line| line.into_iter().find(|waiting| {
                waiting.id == input.id && match input.kind {
                    TurnKind::Prompt(_) if !retry => waiting.start_state == Some(crate::inbox::StartState::Preparing),
                    TurnKind::Prompt(_) | TurnKind::Recover { .. } => waiting.start_state == Some(crate::inbox::StartState::Handing),
                    _ => false,
                }
            }))
        } else {
            None
        };
        let immediate_start = !retry && pending_start.is_some() && matches!(input.kind, TurnKind::Prompt(_));
        match input.kind {
            TurnKind::Prompt(_) if !immediate_start && !retry => {
                let starts = crate::inbox::Left::Starts(input.model.provider.clone());
                self.leave_line(session, &input.id, row.clone(), starts).await?;
            }
            TurnKind::Compact { .. } => {
                self.leave_line(session, &input.id, row.clone(), crate::inbox::Left::Began).await?;
            }
            TurnKind::AgentStarted => self.delivered(session, &input.id, row.clone()).await,
            _ => {}
        }
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("start-left");
        let mut writer = writer.with_snapshots(snapshots);
        let id = input.id.clone();
        let compacting = matches!(input.kind, TurnKind::Compact { .. });
        let agent_started = matches!(input.kind, TurnKind::AgentStarted);
        let recovered = matches!(input.kind, TurnKind::Recover { .. });
        // Stop on a command it waits on stops the turn, as Stop does.
        let (commands, stopped, stopped_turn) = (self.commands.clone(), session.to_owned(), id.clone());
        let stop: crate::foreground::StopTurn = Arc::new(move || {
            let (commands, session, turn) = (commands.clone(), stopped.clone(), stopped_turn.clone());
            Box::pin(async move {
                let Some(commands) = commands.upgrade() else {
                    return;
                };
                let (reply, stopping) = oneshot::channel();
                let request = line::Request::Interrupt {
                    session,
                    resume: false,
                    only: Some(vec![turn]),
                    reply,
                };
                if commands.send(Command::Line(request)).await.is_ok()
                    && let Ok(Ok(line::Stopping::Turn(turn))) = stopping.await
                {
                    let _ = turn.interrupt().await;
                }
            })
        });
        let foreground = crate::foreground::Foreground::new(
            session,
            &cwd,
            self.store.background().clone(),
            stop,
            self.settings.home.clone(),
        );
        let (commands, step_session, step_turn) =
            (self.commands.clone(), session.to_owned(), id.clone());
        let boundary = move || {
            let (commands, session, turn) =
                (commands.clone(), step_session.clone(), step_turn.clone());
            async move {
                if let Some(commands) = commands.upgrade() {
                    let _ = commands.send(Command::StepBoundary { session, turn }).await;
                }
            }
        };
        if immediate_start {
            let wanted = id.clone();
            let starts = crate::inbox::Start { agent: attempt.input.model.provider.clone(), ..Default::default() };
            let stopped = attempt.input.start_cancel.clone();
            let marked = self.store.edit_line(session, move |line| {
                if let Some(waiting) = line.find_mut(&wanted) {
                    waiting.start_state = Some(crate::inbox::StartState::Handing);
                    // (Stopped by now, no restart begins it again.)
                    waiting.starts = (!stopped.is_cancelled()).then_some(starts);
                    (true, true)
                } else {
                    (false, false)
                }
            }).await?;
            if marked != Some(true) {
                return Err(io::Error::other("Send Now intent is missing"));
            }
        }
        if let Some(pending) = pending_start {
            // An adopted native turn can still be at the same unconfirmed
            // handoff. Keep its deadline and receipt semantics as well.
            let row = if immediate_start { row } else { pending.row() };
            let (service, session, id) = (self.clone(), session.to_owned(), id.clone());
            writer = writer.on_accepted_start(Arc::new(move || {
                let (service, session, id, row) = (service.clone(), session.clone(), id.clone(), row.clone());
                Box::pin(async move {
                    service.leave_line(&session, &id, row, crate::inbox::Left::Began).await.map(drop)
                })
            }));
        }
        let turn = RunningTurn::launch(
            attempt,
            writer,
            foreground,
            crate::turn_runtime::Moments::new(session),
            boundary,
            reopen,
        );
        // Taken up from an earlier resident, it may wait to go on on another model still.
        if recovered && let Some(model) = self.store.switching(session, &id).await? {
            turn.switch_to(model);
        }
        Ok(Live {
            _rental: rental,
            _inside: inside,
            turn,
            id,
            compacting,
            agent_started,
        })
    }
}

// COMPAT(2027-03-11): Resolve model selections saved before the portable header named the model. Goes when supported upgrades, restores and rollbacks no longer need the old records.
pub(crate) async fn resolve_legacy_model(
    store: &SessionStore,
    agents: &ResidentAgents,
    session: &str,
) -> io::Result<Option<Value>> {
    Ok(resolve_legacy_header(store, agents, session)
        .await?
        .and_then(|header| header.shared_fields().get("model").cloned()))
}

/// Replace the old automatic selection with an ordinary model. Prefer the last maker
/// that actually held the conversation, then another connected maker's default.
async fn resolve_legacy_header(
    store: &SessionStore,
    agents: &ResidentAgents,
    session: &str,
) -> io::Result<Option<crate::session_store::SessionHeader>> {
    let Some(header) = store.read(session).await? else {
        return Ok(None);
    };
    let current = header.shared_fields().get("model").cloned();
    if !current
        .as_ref()
        .is_some_and(|model| model["providerID"] == "auto")
    {
        return Ok(Some(header));
    }
    let last = store.holding_model(session, current.as_ref()).await?;
    let previous = last
        .as_ref()
        .and_then(|m| m["providerID"].as_str())
        .and_then(Provider::of_model);
    let roster = agents.roster();
    let catalog = roster.catalog(false).await;
    let pick = |entry: &crate::catalog::CatalogEntry| {
        let provider = entry.account.provider();
        if !entry
            .status
            .as_ref()
            .is_ok_and(|s| s.installed && s.signed_in)
        {
            return None;
        }
        if provider.kind == crate::accounts::AgentKind::OpenCode {
            // Its models are kept by the engine, not in this catalog.
            return None;
        }
        let models = &entry.models.as_ref()?.models;
        let available = |m: &&crate::catalog::Model| !m.hidden && !m.retiring;
        let id = models
            .iter()
            .filter(available)
            .find(|m| m.id == "default" || m.aliases.iter().any(|a| a == "default"))
            .or_else(|| models.iter().find(available))?
            .id
            .clone();
        Some(serde_json::json!({"providerID":provider.to_string(),"id":id}))
    };
    let last_entry = catalog.iter().find(|entry| Some(entry.account.provider()) == previous);
    let previous_engine = last_entry
        .filter(|entry| entry.account.provider().kind == crate::accounts::AgentKind::OpenCode
            && entry.status.as_ref().is_ok_and(|s| s.installed && s.signed_in))
        .map(|_| {
            last.as_ref().filter(|model| model["id"].as_str().is_some_and(|id| !id.is_empty()))
                .cloned().unwrap_or_else(|| serde_json::json!({"providerID":"opencode-agent","id":"default"}))
        });
    let chosen = last_entry.and_then(pick)
        .or(previous_engine)
        .or_else(|| catalog.iter().find_map(pick))
        // A temporarily unavailable catalog must not discard the actual model that
        // already ran this conversation. It is still an ordinary model selection.
        .or_else(|| {
            last.filter(|model| {
                model["providerID"]
                    .as_str()
                    .and_then(Provider::of_model)
                    .is_some()
                    && model["id"].as_str().is_some_and(|id| !id.is_empty())
            })
        })
        .unwrap_or_else(|| serde_json::json!({"providerID":"opencode-agent","id":"default"}));
    store
        .change_header(session, move |fields| {
            if !fields
                .get("model")
                .is_some_and(|m| m["providerID"] == "auto")
            {
                return;
            }
            let kind = chosen["providerID"].as_str().and_then(Provider::model_kind);
            fields.insert("model".into(), chosen);
            for key in ["context", "contextWindow", "contextModel"] {
                fields.remove(key);
            }
            if let Some(kind) = kind {
                if let Some(metadata) = fields
                    .entry("metadata")
                    .or_insert_with(|| serde_json::json!({}))
                    .as_object_mut()
                {
                    metadata.insert("kuvoAgent".into(), kind.into());
                }
            }
        })
        .await?;
    store.read(session).await
}

fn stopped() -> io::Error {
    io::Error::new(
        ErrorKind::BrokenPipe,
        "The resident's coding-agent sessions are stopping.",
    )
}

fn question_answer_text(
    ask: &crate::session::QuestionAsk,
    answer: &crate::session::Answer,
    posted: bool,
) -> Option<String> {
    use crate::session::Answer;
    match answer {
        // A legacy holder can still be retrying the original single-answer text.
        Answer::Submitted(values) if !posted && ask.fields.len() == 1 =>
            Some(crate::session::field_text(values.get(&ask.fields[0].key))),
        Answer::Submitted(values) => Some(
            ask.fields
                .iter()
                .map(|field| {
                    format!(
                        "{}\n{}",
                        field.description.as_deref().or(field.title.as_deref()).unwrap_or(&ask.title),
                        field.answer_text(values.get(&field.key))
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
        Answer::Dismissed {
            reason: Some(reason),
        } => Some(reason.clone()),
        Answer::Dismissed { reason: None } => Some(
            "The user dismissed this question without answering it. Don't wait for an answer."
                .into(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_success_on_the_same_account_clears_a_plan_stop() {
        let run = tempfile::tempdir().unwrap();
        let feed = crate::feed::Feed::default();
        let mut settings = feed.subscribe();
        let provider = "claude-code";
        let refused = crate::session::TurnError::billing(Some("billing_error"), None, "").unwrap();
        note_plan(run.path(), provider, &Outcome::Failed(refused), &feed);
        assert_eq!(settings.try_recv().unwrap().data["integrationID"], provider);
        note_plan(run.path(), provider, &Outcome::Interrupted, &feed);
        note_plan(run.path(), "claude-code@5e9389de", &Outcome::Succeeded, &feed);
        assert!(kuvo_store::plan_refusal::active(run.path(), provider));
        note_plan(run.path(), provider, &Outcome::Succeeded, &feed);
        assert!(!kuvo_store::plan_refusal::active(run.path(), provider));
        assert_eq!(settings.try_recv().unwrap().data["integrationID"], provider);
    }
}
