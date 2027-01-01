//! A stuck session check: a running turn's command that prints nothing while using little
//! CPU, or an agent that produces nothing at all for a long time. A command that keeps working,
//! printing or using CPU, is never flagged however long it runs. Samples stay local while a turn runs; only when a stall begins (or grows a lot) does
//! Kuvo wake the session's overseer (its starter, or the bot it reports to), or tell the user if
//! the user started it, with the facts and a way to stop just that command.
//!
//! A command's processes are only ever taken from its agent's own record: the process its agent
//! names for it (OpenCode's shell), or the one process started since it by an agent process that
//! runs this conversation alone (Claude Code, Cursor). Where neither says for sure (an app-server
//! shared by several conversations: Codex, ACP agents), its CPU is unknown, so only the agent
//! producing nothing is noticed, never the command, and `stop_command` refuses rather than risk
//! another conversation's command.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use kuvo_agents::background::{Background, Command, CommandProcess, Printed};
use kuvo_engine::{BoxMessage, Engine, WakeEngine};
use kuvo_os::process::{self, ProcessIdentity, ProcessInfo};
use kuvo_store::now_ms_u64;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::notices::{Notice, Notices};

/// A command with no new output for this long, using little CPU, is stalled.
pub const NO_OUTPUT_STALL: Duration = Duration::from_secs(10 * 60);
/// A command whose output its agent doesn't tell while it runs (Claude Code's), using almost no
/// CPU for this long, may be stalled.
pub const IDLE_COMMAND_STALL: Duration = Duration::from_secs(30 * 60);
/// Across its process tree, this much CPU (percent of one core) is almost none.
pub const ALMOST_NO_CPU_PERCENT: f64 = 2.0;
/// A turn producing no tokens or tool calls for this long, and waiting for nothing, is stalled.
pub const SILENT_TURN: Duration = Duration::from_secs(10 * 60);
/// How often a running turn is sampled locally.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(15);
/// A command whose output its agent tells must have used almost no CPU for at least this long.
pub const CPU_LOW_WINDOW: Duration = Duration::from_secs(5 * 60);
/// Samples taken closer than this to the previous one are skipped.
pub const MIN_SAMPLE_GAP: Duration = Duration::from_secs(10);
/// Tell the overseer again only once the stall's age has grown by this factor.
pub const REPEAT_GROWTH: u64 = 4;
/// A command its agent still lists this long after Kuvo stopped its processes is stuck again.
pub const STOP_SETTLE: Duration = Duration::from_secs(90);
/// Wall time passing this much faster than the computer's awake time means it slept: that time
/// counts toward no stall.
pub const SLEPT_AT_LEAST: Duration = Duration::from_secs(20);
/// Remember a told stall this long after it was last seen, so one that clears and returns (the
/// same command, or the same session going quiet again) isn't announced again.
const NOTIFIED_STALL_KEEP: Duration = Duration::from_secs(60 * 60);
/// How far before a command's start (as Kuvo heard of it) its process may have started.
const STARTED_SLACK_MS: u64 = 5_000;
/// How far a named process's start may be from when its agent says it started.
pub(super) const SAID_START_SLACK_MS: u64 = 2_000;
/// How much of the command's output the wake note carries.
const OUTPUT_TAIL_CHARS: usize = 1_200;
/// How long the stop tool waits between asking a command's tree to stop and killing it.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// How long the stop tool waits for the stopped processes to be gone.
const STOP_CONFIRM: Duration = Duration::from_secs(3);

/// What a stall is, in the box's words.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StallReason {
    NoOutput,
    Silent,
}

/// The stalled session's visible state, kept in `run/work/stalls.json` for the session list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StallView {
    pub reason: StallReason,
    pub since: u64,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<String>,
    pub words: String,
    /// Shown as stuck. A quiet command is not: its work may run where Kuvo can't see it (a
    /// container build, a remote shell, a build daemon), so its row says only how long it has
    /// been quiet, while its overseer is still told.
    #[serde(default)]
    pub warning: bool,
}

/// The process system the stall check reads and stops through; tests replace it.
pub trait ProcessProbe: Send + Sync {
    fn table(&self) -> io::Result<Vec<ProcessInfo>>;
    fn stop(&self, identities: &[ProcessIdentity], grace: Duration) -> io::Result<()>;
}

/// The computer's real process table.
pub struct OsProcesses;

impl ProcessProbe for OsProcesses {
    fn table(&self) -> io::Result<Vec<ProcessInfo>> {
        process::process_table()
    }

    fn stop(&self, identities: &[ProcessIdentity], grace: Duration) -> io::Result<()> {
        process::stop_processes(identities, grace)
    }
}

/// Which processes are a command's, as far as its agent's own record says.
#[derive(Clone, Debug, PartialEq)]
enum Origin {
    /// The command’s root process and its descendants belong to this conversation.
    Sure(ProcessIdentity),
    /// Its processes can't be told apart for sure; why, in words that follow "because".
    Unsure(&'static str),
}

/// An agent process from its holder's record.
struct Holder {
    /// The conversation it runs, when it runs exactly one.
    alone_for: Option<String>,
    process: ProcessIdentity,
    agent: u32,
    started: Option<u64>,
}

/// One snapshot of the computer's processes, indexed.
pub(super) struct Table {
    rows: Vec<ProcessInfo>,
    by_pid: HashMap<u32, usize>,
    children: HashMap<u32, Vec<u32>>,
}

impl Table {
    pub(super) fn new(rows: Vec<ProcessInfo>) -> Self {
        let by_pid: HashMap<u32, usize> =
            rows.iter().enumerate().map(|(at, row)| (row.pid, at)).collect();
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for row in &rows {
            // (A Windows orphan keeps naming a parent PID that may since belong to another process.)
            if by_pid.get(&row.ppid).is_some_and(|at| process::started_under(row, &rows[*at])) {
                children.entry(row.ppid).or_default().push(row.pid);
            }
        }
        Self { rows, by_pid, children }
    }

    pub(super) fn get(&self, pid: u32) -> Option<&ProcessInfo> {
        self.by_pid.get(&pid).map(|at| &self.rows[*at])
    }

    /// `roots` and every live descendant, by identity.
    pub(super) fn tree(&self, roots: &[u32]) -> Vec<ProcessIdentity> {
        let mut seen = HashSet::new();
        let mut queue = roots.to_vec();
        let mut found = Vec::new();
        while let Some(pid) = queue.pop() {
            if !seen.insert(pid) {
                continue;
            }
            let Some(row) = self.get(pid) else { continue };
            found.push(row.identity.clone());
            if let Some(kids) = self.children.get(&pid) {
                queue.extend(kids.iter().copied());
            }
        }
        found.sort_by_key(|identity| identity.pid);
        found
    }

    /// The CPU the tree has used; unknown if any process of it wouldn't say.
    fn cpu_of(&self, tree: &[ProcessIdentity]) -> Option<u64> {
        let mut total = 0u64;
        for identity in tree {
            let row = self.get(identity.pid).filter(|row| row.identity == *identity)?;
            total = total.saturating_add(row.cpu_ms?);
        }
        Some(total)
    }

    fn has(&self, identity: &ProcessIdentity) -> bool {
        self.get(identity.pid).is_some_and(|row| row.identity == *identity)
    }
}

/// The agent processes holders keep, from `run/agents/hold/*.json`.
fn holders(home: &Path) -> Vec<Holder> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(home.join("run/agents/hold")) else {
        return found;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Ok(record) = serde_json::from_slice::<Value>(&bytes) else { continue };
        if record["exited"].is_object() {
            continue;
        }
        let Some(agent) = record["child"].as_u64().and_then(|pid| u32::try_from(pid).ok()) else {
            continue;
        };
        let Ok(process) = serde_json::from_value::<ProcessIdentity>(record["process"].clone()) else {
            continue;
        };
        if record["pid"].as_u64() != Some(u64::from(process.pid)) {
            continue;
        }
        found.push(Holder {
            process,
            alone_for: alone_for(&record["meta"]),
            agent,
            started: record["started"].as_u64(),
        });
    }
    found
}

/// The one conversation a holder's agent runs, when its record names exactly one: its own
/// `session`, with every turn and conversation it notes being that one. A shared app-server's
/// record names several (or none), and its processes can't be told apart by conversation.
fn alone_for(meta: &Value) -> Option<String> {
    let session = meta["session"].as_str().filter(|id| !id.is_empty())?;
    // Child checkpoints name conversations, not PIDs. No child of
    // the agent can be assigned to the parent while they share it.
    match &meta["claudeChildren"] {
        Value::Null => {}
        Value::Array(children) if children.is_empty() => {}
        _ => return None,
    }
    for key in ["turns", "sessions"] {
        match &meta[key] {
            Value::Null => {}
            Value::Object(notes) => {
                if notes.values().any(|note| note["session"].as_str() != Some(session)) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    match &meta["backgroundSessions"] {
        Value::Null => {}
        Value::Object(sessions) => {
            if !sessions.is_empty() {
                return None;
            }
        }
        _ => return None,
    }
    Some(session.to_owned())
}

/// Which processes are `command`'s. `others` are the other commands listed now.
fn attribute(
    command: &Command,
    said: &CommandProcess,
    others: &[Command],
    holders: &[Holder],
    table: &Table,
) -> Origin {
    let earliest = command.started.saturating_sub(STARTED_SLACK_MS);
    // Its agent names its process: that one, if it's still the process it named.
    if let Some(pid) = said.pid {
        let Some(row) = table.get(pid) else {
            return Origin::Unsure("its process has ended");
        };
        let Some(started) = row.started_ms else {
            return Origin::Unsure("the system doesn't say when its process started");
        };
        return if said.started.is_some_and(|at| started.abs_diff(at) <= SAID_START_SLACK_MS) {
            Origin::Sure(row.identity.clone())
        } else {
            Origin::Unsure("the process its agent named has been replaced")
        };
    }
    if said.follows_output {
        return Origin::Unsure("its agent can’t confirm the shell is still running");
    }
    // Otherwise only an agent process running this conversation alone, whose one new child is it.
    let own: Vec<&Holder> = holders
        .iter()
        .filter(|holder| holder.alone_for.as_deref() == Some(command.session.as_str()))
        .collect();
    let [holder] = own.as_slice() else {
        return Origin::Unsure(if own.is_empty() {
            "its agent doesn't name the command's process, and no agent process runs this conversation alone"
        } else {
            "more than one agent process runs this conversation"
        });
    };
    let Some(agent) = table.get(holder.agent) else {
        return Origin::Unsure("its agent's process isn't running");
    };
    // (Its holder notes when it started the agent: a process on that PID started at another time
    // is another process, its PID reused.)
    let same_agent = agent
        .started_ms
        .zip(holder.started)
        .is_some_and(|(started, held)| started.abs_diff(held) <= STARTED_SLACK_MS);
    if !same_agent || !table.get(holder.process.pid).is_some_and(|parent| {
        parent.identity == holder.process && process::started_under(agent, parent)
    }) {
        return Origin::Unsure("its agent's process can't be told from another on the same number");
    }
    if others.iter().any(|other| {
        other.running
            && other.session == command.session
            && other.id != command.id
            && other.started >= earliest
    }) {
        return Origin::Unsure("another command started alongside it");
    }
    let candidates: Vec<u32> = table
        .children
        .get(&agent.pid)
        .into_iter()
        .flatten()
        .copied()
        .filter(|pid| {
            table
                .get(*pid)
                .and_then(|row| row.started_ms)
                .is_some_and(|started| started >= earliest)
        })
        .collect();
    match candidates.as_slice() {
        [one] => match table.get(*one) {
            Some(row) if row.started_ms.is_some_and(|at| at.abs_diff(command.started) <= STARTED_SLACK_MS) => {
                Origin::Sure(row.identity.clone())
            }
            _ => Origin::Unsure("its agent started a different process later"),
        },
        [] => Origin::Unsure("its process isn't running"),
        _ => Origin::Unsure("its agent started more than one process since"),
    }
}

#[derive(Clone)]
struct CpuSample {
    at: u64,
    cpu_ms: u64,
    tree: Vec<ProcessIdentity>,
}

struct CommandState {
    session: String,
    last_output_at: u64,
    last_output: String,
    last_output_total: u64,
    /// Whether any output was seen for it, so its agent tells what it prints.
    seen_output: bool,
    follows_output: bool,
    /// Since when its agent is known never to have started it.
    unstarted: Option<u64>,
    // Keep the first birth identity across gaps and changes in the tree.
    root: Option<ProcessIdentity>,
    origin: Origin,
    cpu_ms: Option<u64>,
    cpu_percent: Option<f64>,
    /// The last sample of its CPU.
    last_cpu: Option<CpuSample>,
    /// Since when its CPU has stayed almost idle, sample to sample, with one tree.
    low_since: Option<u64>,
    last_sample_at: Option<u64>,
    /// When Kuvo stopped its processes, and for which stall.
    stopped: Option<(u64, Option<StallReason>)>,
    stall: Option<StallState>,
}

impl CommandState {
    fn new(command: &Command, output: Option<&Printed>, now: u64) -> Self {
        let (text, total) = output
            .map(|printed| (printed.output.clone(), printed.total))
            .unwrap_or_default();
        let seen = total > 0 || !text.is_empty();
        Self {
            session: command.session.clone(),
            last_output_at: if seen { now } else { command.started },
            last_output: text,
            last_output_total: total,
            seen_output: seen,
            follows_output: false,
            unstarted: None,
            root: None,
            origin: Origin::Unsure("it hasn't been looked at yet"),
            cpu_ms: None,
            cpu_percent: None,
            last_cpu: None,
            low_since: None,
            last_sample_at: None,
            stopped: None,
            stall: None,
        }
    }

    fn observe_output(&mut self, printed: &Printed, now: u64) {
        if printed.total == self.last_output_total && printed.output == self.last_output {
            return;
        }
        if printed.total > 0 || !printed.output.is_empty() {
            self.seen_output = true;
            self.last_output_at = now;
        }
        self.last_output = printed.output.clone();
        self.last_output_total = printed.total;
    }

    /// Its agent tells what it prints, so a stretch with nothing new means nothing was printed.
    fn output_known(&self) -> bool {
        self.follows_output || self.seen_output
    }

    fn sample(&mut self, table: &Table, now: u64) {
        if let Origin::Sure(root) = &self.origin
            && self.root.get_or_insert_with(|| root.clone()) != root
        {
            self.origin = Origin::Unsure("the command’s process has changed");
        }
        let tree = match &self.origin {
            Origin::Sure(root) => table.tree(&[root.pid]),
            Origin::Unsure(_) => Vec::new(),
        };
        self.last_sample_at = Some(now);
        let cpu_ms = if tree.is_empty() { None } else { table.cpu_of(&tree) };
        let Some(cpu_ms) = cpu_ms else {
            self.cpu_ms = None;
            self.cpu_percent = None;
            self.last_cpu = None;
            self.low_since = None;
            return;
        };
        let sample = CpuSample { at: now, cpu_ms, tree };
        let last = self.last_cpu.as_ref().filter(|last| last.tree == sample.tree);
        self.cpu_percent = last.and_then(|last| percent(last, now, cpu_ms));
        self.low_since = low_since(self.last_cpu.as_ref(), self.low_since, &sample);
        self.last_cpu = Some(sample);
        self.cpu_ms = Some(cpu_ms);
    }

    /// How long its CPU has stayed almost idle, up to its last sample.
    fn low_for(&self) -> u64 {
        self.low_since
            .zip(self.last_cpu.as_ref())
            .map_or(0, |(since, last)| last.at.saturating_sub(since))
    }

    fn slept(&mut self, slept: u64, now: u64) {
        self.last_output_at = self.last_output_at.saturating_add(slept).min(now);
        if let Some((at, _)) = &mut self.stopped {
            *at = at.saturating_add(slept).min(now);
        }
        if let Some(at) = &mut self.unstarted {
            *at = at.saturating_add(slept).min(now);
        }
        // (CPU while asleep says nothing of the command.)
        self.last_cpu = None;
        self.low_since = None;
        self.cpu_percent = None;
        self.stall = None;
    }
}

fn percent(before: &CpuSample, now: u64, cpu_ms: u64) -> Option<f64> {
    (now > before.at && cpu_ms >= before.cpu_ms)
        .then(|| (cpu_ms - before.cpu_ms) as f64 / (now - before.at) as f64 * 100.0)
}

/// Since when CPU has stayed almost idle, once `next` follows `last`: from the earlier sample if the
/// stretch between them was idle with one tree; none if it rose, or a process started or ended.
fn low_since(last: Option<&CpuSample>, since: Option<u64>, next: &CpuSample) -> Option<u64> {
    let last = last.filter(|last| last.tree == next.tree)?;
    percent(last, next.at, next.cpu_ms)
        .is_some_and(|percent| percent <= ALMOST_NO_CPU_PERCENT)
        .then(|| since.unwrap_or(last.at))
}

#[derive(Clone)]
struct StallState {
    /// What its notices are remembered by: the command, or the session going quiet.
    key: String,
    reason: StallReason,
    since: u64,
    at: u64,
    command_id: Option<String>,
    command: Option<String>,
    /// Kuvo stopped its processes and its agent still lists it.
    after_stop: bool,
    /// Its agent never started it.
    unstarted: bool,
    /// Its agent tells what the command prints, so its quiet means nothing was printed.
    output_known: bool,
}

impl StallState {
    fn view(&self) -> StallView {
        let (words, warning) = match (self.reason, self.after_stop) {
            (_, true) => ("Stuck: still waits on a stopped command", true),
            _ if self.unstarted => ("Stuck: command never started", true),
            (StallReason::NoOutput, false) if self.output_known => ("No new output", false),
            (StallReason::NoOutput, false) => ("Low activity", false),
            (StallReason::Silent, false) => ("Stuck: agent has produced nothing", true),
        };
        StallView {
            reason: self.reason,
            since: self.since,
            at: self.at,
            command: self.command.clone(),
            command_id: self.command_id.clone(),
            words: words.to_owned(),
            warning,
        }
    }
}

struct SessionState {
    last_activity: u64,
    stall: Option<StallState>,
}

#[derive(Default)]
struct SessionActivity {
    at: u64,
    open_tools: HashSet<String>,
    anonymous_tools: usize,
    needs_read: bool,
}

impl SessionActivity {
    fn has_open_tool(&self) -> bool {
        self.needs_read || !self.open_tools.is_empty() || self.anonymous_tools > 0
    }

    /// Parallel calls can span many assistant messages. The idle row
    /// ends the previous turn, including any tools it left unfinished.
    async fn from_turn(source: &dyn kuvo_engine::AgentSessionSource, session: &str, at: u64) -> Option<Self> {
        const PAGE: u32 = 64;
        let mut activity = Self { at, ..Self::default() };
        let mut rows = source.recent(session, PAGE).await.ok()?;
        loop {
            for row in &rows {
                if row["type"] == "idle" {
                    return Some(activity);
                }
                for block in row["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool" && matches!(
                        block["state"]["status"].as_str(), Some("running" | "pending" | "streaming")
                    ) {
                        activity.called(block);
                    }
                }
            }
            if rows.len() < PAGE as usize {
                return Some(activity);
            }
            let before = rows.last()?["id"].as_str()?;
            rows = source.before(session, before, PAGE).await.ok()??;
        }
    }

    fn called(&mut self, data: &Value) {
        match tool_call_id(data) {
            Some(id) => { self.open_tools.insert(id); }
            None => self.anonymous_tools = self.anonymous_tools.saturating_add(1),
        }
    }
}

#[derive(Clone)]
struct Told {
    /// The stall's age when last told.
    age: u64,
    rounds: u32,
    seen_at: u64,
}

#[derive(Default)]
struct Tracker {
    commands: HashMap<String, CommandState>,
    sessions: HashMap<String, SessionState>,
    activity: HashMap<String, SessionActivity>,
    told: HashMap<String, Told>,
    written: Option<String>,
    /// The last check's wall and awake clocks, to tell when the computer slept between.
    clock: Option<(u64, i64)>,
    /// The last check's time: what a stop is timed by, as the checks are.
    checked_at: Option<u64>,
}

impl Tracker {
    /// The computer slept `slept` ms since the last check, at `now`: what came before counts as
    /// that much later, and what came after it woke stays when it was (never later than now).
    fn slept(&mut self, slept: u64, now: u64) {
        let later = |at: u64| at.saturating_add(slept).min(now);
        for command in self.commands.values_mut() {
            command.slept(slept, now);
        }
        for session in self.sessions.values_mut() {
            session.last_activity = later(session.last_activity);
            session.stall = None;
        }
        for activity in self.activity.values_mut() {
            activity.at = later(activity.at);
        }
    }

    /// Each session's stall: its earliest stuck command's, or its own silence.
    fn stalls(&self) -> BTreeMap<String, StallState> {
        let mut stalls = BTreeMap::new();
        for (session, state) in &self.sessions {
            let command = self
                .commands
                .values()
                .filter(|command| command.session == *session)
                .filter_map(|command| command.stall.as_ref())
                .min_by_key(|stall| (stall.at, stall.since));
            if let Some(stall) = command.or(state.stall.as_ref()) {
                stalls.insert(session.clone(), stall.clone());
            }
        }
        stalls
    }

    /// The visible stalls as written, when they changed.
    fn visible_change(&mut self) -> Option<String> {
        let visible: BTreeMap<String, StallView> =
            self.stalls().into_iter().map(|(session, stall)| (session, stall.view())).collect();
        let mut text = serde_json::to_string(&visible).unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        if self.written.as_deref() == Some(text.as_str()) {
            None
        } else {
            self.written = Some(text.clone());
            Some(text)
        }
    }
}

struct Inner {
    home: PathBuf,
    notices: Notices,
    engine: Engine,
    background: OnceLock<Background>,
    probe: Arc<dyn ProcessProbe>,
    path: PathBuf,
    state: Mutex<Tracker>,
}

/// Locally checks running sessions for stalls, publishes them, and wakes those who oversee them.
#[derive(Clone)]
pub struct Stalls {
    inner: Arc<Inner>,
}

/// A notice due: the facts as they were sampled.
struct Due {
    session: String,
    stall: StallState,
    age_ms: u64,
    round: u32,
    output: String,
    output_total: u64,
    cpu_ms: Option<u64>,
    cpu_percent: Option<f64>,
    /// Why Kuvo can't stop just this command, when it can't.
    unstoppable: Option<&'static str>,
}

impl Stalls {
    pub fn new(home: &Path, notices: Notices, engine: Engine) -> Self {
        Self {
            inner: Arc::new(Inner {
                home: home.to_owned(),
                notices,
                engine,
                background: OnceLock::new(),
                probe: Arc::new(OsProcesses),
                path: home.join("run/work/stalls.json"),
                state: Mutex::default(),
            }),
        }
    }

    /// Use another process source (tests).
    pub fn with_probe(self, probe: Arc<dyn ProcessProbe>) -> Self {
        let notices = self.inner.notices.clone();
        self.rebuilt(notices, probe)
    }

    /// Tell into this notice history (the one its clients are told of).
    pub fn with_notices(self, notices: Notices) -> Self {
        let probe = self.inner.probe.clone();
        self.rebuilt(notices, probe)
    }

    fn rebuilt(self, notices: Notices, probe: Arc<dyn ProcessProbe>) -> Self {
        Self {
            inner: Arc::new(Inner {
                home: self.inner.home.clone(),
                notices,
                engine: self.inner.engine.clone(),
                background: self.inner.background.clone(),
                probe,
                path: self.inner.path.clone(),
                state: Mutex::default(),
            }),
        }
    }

    pub fn attach(&self, background: Background) {
        let _ = self.inner.background.set(background);
    }

    pub fn background(&self) -> Option<Background> {
        self.inner.background.get().cloned()
    }

    fn tracker(&self) -> std::sync::MutexGuard<'_, Tracker> {
        self.inner.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Starts the local sampling loop: no timer runs while no session has a turn.
    pub fn start(&self) -> tokio::task::JoinHandle<()> {
        let stalls = self.clone();
        tokio::spawn(async move {
            let path = &stalls.inner.path;
            if !path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == 3)
                || std::fs::read(path).as_deref().ok() != Some(b"{}\n")
            {
                stalls.write(Some("{}\n".to_owned()));
            }
            stalls.tracker().written = Some("{}\n".to_owned());
            let mut running = stalls
                .inner
                .engine
                .agent_source()
                .and_then(|source| source.running_changes());
            let mut background = stalls.background().map(|background| background.changes());
            let mut events = stalls.inner.engine.agent_events();
            stalls.note_missed(now_ms_u64());
            let mut next_sample: Option<tokio::time::Instant> = None;
            let check = |stalls: Stalls| async move {
                stalls.check(now_ms_u64(), process::awake_millis().ok()).await;
            };
            loop {
                let active = !stalls.inner.engine.running_sessions().is_empty();
                if active != next_sample.is_some() {
                    next_sample = active.then(|| tokio::time::Instant::now() + SAMPLE_EVERY);
                    check(stalls.clone()).await;
                }
                let sample_now = tokio::select! {
                    changed = async {
                        match &mut running {
                            Some(changed) => changed.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if changed.is_err() { running = None; }
                        true
                    }
                    changed = async {
                        match &mut background {
                            Some(changed) => changed.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if changed.is_err() { background = None; }
                        true
                    }
                    event = async {
                        match &mut events {
                            Some(events) => events.recv().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        match event {
                            Ok(event) => stalls.note_agent_event(
                                &event.session, event.kind, &event.data, now_ms_u64(),
                            ),
                            Err(kuvo_engine::NotHeard::Missed) => stalls.note_missed(now_ms_u64()),
                            Err(kuvo_engine::NotHeard::Closed) => events = None,
                        }
                        false
                    }
                    () = async {
                        match next_sample {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    } => true,
                };
                if sample_now {
                    if let Some(events) = &events {
                        for session in stalls.inner.engine.running_sessions().iter() {
                            if let Some(at) = events.streamed_at(session) {
                                stalls.note_streamed(session, at);
                            }
                        }
                    }
                    let active = !stalls.inner.engine.running_sessions().is_empty();
                    next_sample = active.then(|| tokio::time::Instant::now() + SAMPLE_EVERY);
                    check(stalls.clone()).await;
                }
            }
        })
    }

    fn write(&self, text: Option<String>) {
        let Some(text) = text else { return };
        if let Some(parent) = self.inner.path.parent() {
            let _ = kuvo_store::files::create_private_dirs(parent);
        }
        // Every resident starts with an empty view and samples its own processes.
        let _ = kuvo_store::files::write_atomic_unflushed(&self.inner.path, text.as_bytes());
    }

    /// Called for each agent event (in tests and by the resident's follower).
    pub fn note_event(&self, session: &str, kind: &str, now: u64) {
        self.note_agent_event(session, kind, &Value::Null, now);
    }

    /// As [`Stalls::note_event`], with the event's data (a tool call's id, for one).
    pub fn note_agent_event(&self, session: &str, kind: &str, data: &Value, now: u64) {
        let mut tracker = self.tracker();
        if !produces_work(kind) {
            if matches!(
                kind,
                "session.execution.succeeded"
                    | "session.execution.failed"
                    | "session.execution.interrupted"
            ) && let Some(activity) = tracker.activity.get_mut(session)
            {
                activity.open_tools.clear();
                activity.anonymous_tools = 0;
                activity.needs_read = false;
            }
            return;
        }
        let activity = tracker
            .activity
            .entry(session.to_owned())
            .or_insert_with(|| SessionActivity { at: now, ..Default::default() });
        match kind {
            "session.tool.called" => activity.called(data),
            "session.tool.success" | "session.tool.failed" => match tool_call_id(data) {
                Some(id) => {
                    activity.open_tools.remove(&id);
                }
                None => activity.anonymous_tools = activity.anonymous_tools.saturating_sub(1),
            },
            _ => {}
        }
        activity.at = activity.at.max(now);
        if let Some(state) = tracker.sessions.get_mut(session)
            && now >= state.last_activity
        {
            state.last_activity = now;
            state.stall = None;
        }
    }

    /// `session` streamed a piece of text or thinking at `at` (which comes as no event): long
    /// thinking or a large write is activity, not silence.
    pub fn note_streamed(&self, session: &str, at: u64) {
        let mut tracker = self.tracker();
        if let Some(activity) = tracker.activity.get_mut(session) {
            activity.at = activity.at.max(at);
        } else {
            tracker
                .activity
                .insert(session.to_owned(), SessionActivity { at, ..Default::default() });
        }
        if let Some(state) = tracker.sessions.get_mut(session)
            && at > state.last_activity
        {
            state.last_activity = at;
            state.stall = None;
        }
    }

    /// A gap can hide either side of a tool call. Until the turn
    /// can be read again, its quiet is not evidence of a stall.
    pub fn note_missed(&self, now: u64) {
        let running = self.inner.engine.running_sessions();
        let mut tracker = self.tracker();
        tracker.activity.clear();
        for session in running.iter() {
            tracker.activity.insert(session.clone(), SessionActivity {
                at: now, needs_read: true, ..Default::default()
            });
        }
        for state in tracker.sessions.values_mut() {
            state.last_activity = now;
            state.stall = None;
        }
    }

    /// One sample now (`now` is Unix milliseconds), with no sleep to account for: update local
    /// state, publish visible stalls and deliver any notice that is due.
    pub async fn check_at(&self, now: u64) {
        self.check(now, None).await;
    }

    /// One sample at wall time `now` and the computer's awake clock `awake` (milliseconds; none
    /// if unknown): wall time that passed while it slept counts toward no stall.
    pub async fn check(&self, now: u64, awake: Option<i64>) {
        let Some(background) = self.background() else {
            return;
        };
        let listed = background.commands();
        let commands: Vec<Command> = listed
            .iter()
            .filter(|command| command.running && command.foreground)
            .cloned()
            .collect();
        // (A command's process and the process table are read only when it is due a sample.)
        let gap = MIN_SAMPLE_GAP.as_millis() as u64;
        let to_sample: HashSet<String> = {
            let tracker = self.tracker();
            commands
                .iter()
                .filter(|command| {
                    tracker.commands.get(&command.id).is_none_or(|state| {
                        state.last_sample_at.is_none_or(|last| now >= last.saturating_add(gap))
                    })
                })
                .map(|command| command.id.clone())
                .collect()
        };
        let sampling = !to_sample.is_empty();
        let mut outputs = HashMap::new();
        let mut said = HashMap::new();
        for command in &commands {
            if let Some(printed) = background.printed(&command.id).await {
                outputs.insert(command.id.clone(), printed);
            }
            if to_sample.contains(&command.id)
                && let Some(process) = background.process(&command.id).await
            {
                said.insert(command.id.clone(), process);
            }
        }
        let table = if sampling {
            Some(self.table().await.unwrap_or_else(|_| Table::new(Vec::new())))
        } else {
            None
        };
        let holders = if sampling { holders(&self.inner.home) } else { Vec::new() };
        let engine = &self.inner.engine;
        let running = engine.running_sessions();
        let mut asking = HashSet::new();
        let work = engine.work_engine();
        for session in running.iter() {
            let needs_read = self.tracker().activity.get(session).is_some_and(|a| a.needs_read);
            if needs_read && let Some(source) = engine.agent_source()
                && let Some(activity) = SessionActivity::from_turn(source.as_ref(), session, now).await
            {
                self.tracker().activity.insert(session.clone(), activity);
            }
            if let Some((permissions, questions)) = work.asks(session).await
                && (!permissions.is_empty() || !questions.is_empty())
            {
                asking.insert(session.clone());
            }
        }
        // The table could belong to the next command. Discard this
        // sample before changing any timers or publishing a notice.
        if sampling && background.commands() != listed {
            return;
        }
        let busy_work = background.work(false);
        let parents = background.child_parents();
        let (due, written) = {
            let mut guard = self.tracker();
            let tracker = &mut *guard;
            if let Some(awake) = awake {
                if let Some((wall_before, awake_before)) = tracker.clock {
                    let wall = now.saturating_sub(wall_before);
                    let awake_passed = u64::try_from(awake.saturating_sub(awake_before)).unwrap_or(0);
                    let slept = wall.saturating_sub(awake_passed);
                    if slept >= SLEPT_AT_LEAST.as_millis() as u64 {
                        tracker.slept(slept, now);
                    }
                }
                tracker.clock = Some((now, awake));
            }
            tracker.checked_at = Some(now);
            tracker.sessions.retain(|session, _| running.contains(session));
            tracker.commands.retain(|id, state| {
                running.contains(&state.session)
                    && commands.iter().any(|command| &command.id == id && command.session == state.session)
            });
            tracker.activity.retain(|_, activity| {
                activity.has_open_tool() || now.saturating_sub(activity.at) < 86_400_000
            });
            let keep = NOTIFIED_STALL_KEEP.as_millis() as u64;
            tracker.told.retain(|_, told| now.saturating_sub(told.seen_at) < keep);
            for command in &commands {
                let state = tracker
                    .commands
                    .entry(command.id.clone())
                    .or_insert_with(|| CommandState::new(command, outputs.get(&command.id), now));
                if let Some(printed) = outputs.get(&command.id) {
                    state.observe_output(printed, now);
                }
                let said = said.get(&command.id).cloned().unwrap_or_default();
                state.follows_output |= said.follows_output;
                if to_sample.contains(&command.id) {
                    state.unstarted = (said.unstarted && !asking.contains(&command.session))
                        .then(|| state.unstarted.unwrap_or(now));
                }
                if let Some(table) = &table
                    && to_sample.contains(&command.id)
                {
                    state.origin = if said.pid.is_none() && parents.contains(&command.session) {
                        Origin::Unsure("a subagent shares its agent process")
                    } else {
                        attribute(command, &said, &listed, &holders, table)
                    };
                    state.sample(table, now);
                }
                let condition = command_stall(state, now);
                let output_known = state.output_known();
                let unstarted = state.unstarted.is_some();
                state.stall = condition.map(|(reason, since, after_stop)| {
                    let at = state
                        .stall
                        .as_ref()
                        .filter(|stall| stall.after_stop == after_stop)
                        .map_or(now, |stall| stall.at);
                    StallState {
                        key: if after_stop {
                            format!("command:{}:after-stop", command.id)
                        } else {
                            format!("command:{}", command.id)
                        },
                        reason,
                        since,
                        at,
                        command_id: Some(command.id.clone()),
                        command: Some(command.command.clone()),
                        after_stop,
                        unstarted,
                        output_known,
                    }
                });
            }
            for session in running.iter() {
                let activity = tracker.activity.get(session);
                let activity_at = activity.map(|activity| activity.at);
                let open_tool = activity.is_some_and(SessionActivity::has_open_tool);
                // (A turn's quiet counts from its start, never from an earlier turn's activity.)
                let state = tracker.sessions.entry(session.clone()).or_insert_with(|| SessionState {
                    last_activity: now,
                    stall: None,
                });
                if let Some(at) = activity_at {
                    state.last_activity = state.last_activity.max(at);
                }
                // (A subagent's activity reaches its parent's feed, not its own events, so its
                // quiet says nothing; its parent counts it as work.)
                let subagent = background.has_child(session);
                let has_command = commands.iter().any(|command| &command.session == session);
                // (A command it left running is no work of the turn's: one that waits for it does so
                // in a step.)
                let has_work = parents.contains(session) || busy_work.get(session).is_some_and(|work| {
                    !work.subagents.is_empty() || !work.tasks.is_empty()
                });
                // (Waiting on something is no silence: its quiet counts from when that ends.)
                if subagent || has_command || asking.contains(session) || open_tool || has_work {
                    state.last_activity = state.last_activity.max(now);
                    state.stall = None;
                    continue;
                }
                if now.saturating_sub(state.last_activity) < SILENT_TURN.as_millis() as u64 {
                    state.stall = None;
                    continue;
                }
                let since = state.last_activity;
                if state.stall.as_ref().is_none_or(|stall| stall.since != since) {
                    state.stall = Some(StallState {
                        key: format!("silent:{session}"),
                        reason: StallReason::Silent,
                        since,
                        at: now,
                        command_id: None,
                        command: None,
                        after_stop: false,
                        unstarted: false,
                        output_known: true,
                    });
                }
            }
            let mut due = Vec::new();
            for (session, stall) in tracker.stalls() {
                let age = now.saturating_sub(stall.since);
                let told = tracker.told.get_mut(&stall.key);
                let round = told.as_ref().map_or(0, |told| told.rounds);
                let is_due = match told {
                    None => true,
                    Some(told) => {
                        told.seen_at = now;
                        age >= told.age.saturating_mul(REPEAT_GROWTH)
                    }
                };
                if !is_due {
                    continue;
                }
                let command = stall.command_id.as_ref().and_then(|id| tracker.commands.get(id));
                due.push(Due {
                    session,
                    age_ms: age,
                    round,
                    output: command.map(|state| tail_chars(&state.last_output, OUTPUT_TAIL_CHARS)).unwrap_or_default(),
                    output_total: command.map_or(0, |state| state.last_output_total),
                    cpu_ms: command.and_then(|state| state.cpu_ms),
                    cpu_percent: command.and_then(|state| state.cpu_percent),
                    unstoppable: command.and_then(|state| match state.origin {
                        Origin::Sure(_) if !stall.after_stop => None,
                        Origin::Sure(_) => Some("its process has already been stopped"),
                        Origin::Unsure(why) => Some(why),
                    }),
                    stall,
                });
            }
            (due, tracker.visible_change())
        };
        self.write(written);
        for notice in due {
            if self.deliver(&notice).await {
                let mut tracker = self.tracker();
                let rounds = notice.round.saturating_add(1);
                tracker.told.insert(
                    notice.stall.key.clone(),
                    Told { age: notice.age_ms.max(1), rounds, seen_at: now },
                );
            }
        }
    }

    async fn table(&self) -> io::Result<Table> {
        let probe = self.inner.probe.clone();
        tokio::task::spawn_blocking(move || probe.table().map(Table::new))
            .await
            .map_err(io::Error::other)?
    }

    /// A live child's parent is known even if its saved header is incomplete.
    pub(super) fn live_parent(&self, session: &str) -> Option<String> {
        self.inner.background.get()?.child_parent(session)
    }

    /// Prefer the live relationship. A missing or unusable address must not
    /// hide the bot the session reports to. Never wake the stalled session itself.
    async fn overseer(&self, wake: &WakeEngine, session: &str, data: &Value) -> Option<String> {
        let live = self.live_parent(session);
        let candidates = match live.as_deref() {
            Some(parent) => [Some(parent), None],
            None => [kuvo_engine::started_by(data), data["parentID"].as_str()],
        };
        for id in candidates.into_iter().flatten() {
            if id != session && !id.trim().is_empty() && wake.session(id).await.ok().flatten().is_some() {
                return Some(id.to_owned());
            }
        }
        let bot = data["metadata"]["kuvo"]["by"]["bot"]
            .as_str()
            .filter(|id| crate::bots::here::bot_id(id))?;
        let saved = std::fs::read_to_string(self.inner.home.join("bots").join(bot).join("session")).ok()?;
        let id = saved.trim();
        if id.is_empty() || id == session {
            return None;
        }
        wake.session(id).await.ok().flatten().map(|_| id.to_owned())
    }

    async fn deliver(&self, notice: &Due) -> bool {
        let Some(data) = self
            .inner
            .engine
            .work_engine()
            .session_data(&notice.session)
            .await
            .ok()
        else {
            return false;
        };
        let title = data["title"]
            .as_str()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or("New Session");
        let reason = notice.stall.reason;
        if let Some(wake) = self.inner.engine.agents_wake_engine()
            && let Some(starter) = self.overseer(&wake, &notice.session, &data).await
        {
            let summary = match reason {
                StallReason::NoOutput if notice.stall.unstarted => format!("A command in {title} never started"),
                StallReason::NoOutput => format!("Quiet command in {title}"),
                StallReason::Silent => format!("{title} is stuck with no activity"),
            };
            // (Each stall has its own: one told before, then gone, is news again when it returns.)
            let occurrence = format!("stall:{}:{}:{}", notice.stall.key, notice.stall.since, notice.round);
            let text = note_text(notice, title);
            if wake.deliver(&starter, &occurrence, &text, Some(&summary)).await.is_ok() {
                return true;
            }
        }
        let minutes = minutes(notice.age_ms);
        let output_known = notice.stall.output_known;
        let subtitle = match (reason, notice.stall.after_stop) {
            (_, true) => "Still waiting on a stopped command",
            _ if notice.stall.unstarted => "Its command never started",
            (StallReason::NoOutput, _) if output_known => "No new output and little CPU",
            (StallReason::NoOutput, _) => "Low activity",
            (StallReason::Silent, _) => "No tokens or tool calls",
        };
        let body = match (reason, notice.stall.command.as_deref()) {
            (StallReason::Silent, _) => {
                format!("Its agent has produced nothing for {minutes} min, and it waits for no command.")
            }
            (_, Some(command)) if notice.stall.after_stop => format!(
                "Kuvo stopped its command {minutes} min ago, but its agent still waits on it: {}",
                first_line(command)
            ),
            (_, Some(command)) if notice.stall.unstarted => format!(
                "Its agent has waited {minutes} min on a command it never started: {}",
                first_line(command)
            ),
            (_, Some(command)) => format!(
                "{} for {minutes} min (CPU {}): {}. It may be a legitimate wait.",
                if output_known { "No new output" } else { "Low activity" },
                cpu_words(notice.cpu_ms, notice.cpu_percent, notice.unstoppable),
                first_line(command)
            ),
            _ => format!("Stuck for {minutes} min."),
        };
        let mut extra = Map::new();
        extra.insert("session".into(), json!(notice.session));
        extra.insert("reason".into(), json!(reason));
        if let Some(command) = &notice.stall.command {
            extra.insert("command".into(), json!(command));
        }
        if let Some(id) = &notice.stall.command_id {
            extra.insert("commandId".into(), json!(id));
        }
        let notice = Notice {
            title: match (reason, notice.stall.after_stop) {
                (StallReason::NoOutput, false) if !notice.stall.unstarted => format!("{title} has a quiet command"),
                _ => format!("{title} is stuck"),
            },
            subtitle: Some(subtitle.to_owned()),
            body: Some(body),
            category: "blocked".to_owned(),
            thread: Some(notice.session.clone()),
            data: extra,
        };
        self.inner.notices.apart(|notices| notices.tell(notice)).await == Some(true)
    }

    /// Stops only the stuck command of `session` (its process tree), not the session, and tells
    /// its agent inside the turn to carry on. `selector` is a command id or command text; none
    /// picks the stalled command or the only running foreground command. Refuses when Kuvo can't
    /// tell the command's processes from another conversation's for sure.
    pub async fn stop_command(
        &self,
        session: &str,
        title: &str,
        selector: Option<&str>,
    ) -> Result<String, String> {
        let Some(background) = self.background() else {
            return Err("Kuvo can’t see this session’s commands now.".into());
        };
        let listed = background.running(session, true);
        let command = {
            let tracker = self.tracker();
            let mut choices: Vec<&Command> =
                listed.iter().filter(|command| command.foreground).collect();
            let selector = selector.map(str::trim).filter(|text| !text.is_empty());
            if let Some(selector) = selector {
                choices.retain(|command| command.id == selector || command.command.trim() == selector);
            } else if let Some(stalled) = choices.iter().copied().find(|command| {
                tracker.commands.get(&command.id).is_some_and(|state| state.stall.is_some())
            }) {
                choices = vec![stalled];
            }
            match choices.as_slice() {
                [] if selector.is_some() => {
                    return Err(format!("There’s no running command like that in “{title}”."));
                }
                [] => return Err(format!("There’s no running command in “{title}”.")),
                [one] => (*one).clone(),
                many => {
                    let ids = many
                        .iter()
                        .map(|command| format!("{} ({})", command.id, first_line(&command.command)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(format!(
                        "“{title}” has more than one command running: {ids}. Give the command id to stop."
                    ));
                }
            }
        };
        let table = self.table().await.map_err(|error| {
            format!("Kuvo couldn’t check the command in “{title}”: {error}")
        })?;
        let said = background.process(&command.id).await.unwrap_or_default();
        let holders = holders(&self.inner.home);
        let origin = attribute(&command, &said, &listed, &holders, &table);
        let root = match origin {
            Origin::Sure(root) => root,
            Origin::Unsure(why) => {
                return Err(format!(
                    "Kuvo can’t stop just this command in “{title}”, because {why}, so it can’t be sure which processes are this session’s. Nothing was stopped. stop_session ends the whole session."
                ));
            }
        };
        let tree = table.tree(&[root.pid]);
        let pinned = self.tracker().commands.get(&command.id).and_then(|state| state.root.clone());
        // A start-time tolerance can help locate the shell, but cannot
        // authorize a stop. Require a matching birth identity, or an exact
        // agent start time when the first sample hasn't run yet.
        let same = match pinned {
            Some(known) => known == root,
            None => said.pid == Some(root.pid) && said.started == table.get(root.pid).and_then(|row| row.started_ms),
        };
        if !same
            || (said.pid.is_none() && background.child_parents().contains(session))
            || background.running(session, true) != listed
        {
            return Err(format!("Kuvo couldn’t verify the same command is still running in “{title}”. Nothing was stopped."));
        }
        let probe = self.inner.probe.clone();
        let stopping = tree.clone();
        let stopped = tokio::task::spawn_blocking(move || probe.stop(&stopping, STOP_GRACE))
            .await
            .map_err(io::Error::other)
            .and_then(|result| result);
        if let Err(error) = stopped {
            return Err(format!("Kuvo couldn’t stop the command in “{title}”: {error}"));
        }
        // (Said stopped only once its processes are gone.)
        let deadline = tokio::time::Instant::now() + STOP_CONFIRM;
        loop {
            let table = self.table().await.map_err(|error| {
                format!("Kuvo couldn’t check whether the command in “{title}” stopped: {error}")
            })?;
            if !tree.iter().any(|identity| table.has(identity)) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "Kuvo asked the command in “{title}” to stop, but it’s still running."
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (reason, now) = {
            let mut tracker = self.tracker();
            let now = tracker.checked_at.unwrap_or_else(now_ms_u64);
            let stall = tracker.commands.get_mut(&command.id).and_then(|state| {
                let stall = state.stall.take();
                state.stopped = Some((now, stall.as_ref().map(|stall| stall.reason)));
                stall
            });
            let reason = stall.filter(|stall| stall.output_known).map(|stall| stall.reason);
            if let Some(state) = tracker.sessions.get_mut(session) {
                state.stall = None;
            }
            let written = tracker.visible_change();
            drop(tracker);
            self.write(written);
            (reason, now)
        };
        let minutes = minutes(now.saturating_sub(command.started));
        if let Some(wake) = self.inner.engine.agents_wake_engine() {
            let text = match reason {
                Some(StallReason::NoOutput) => format!(
                    "Kuvo stopped the command after {minutes} minutes without output. Carry on with the task."
                ),
                _ => format!("Kuvo stopped the command after {minutes} minutes. Carry on with the task."),
            };
            let id = wake.message_id().unwrap_or_else(|_| format!("msg_stop_{}", command.id));
            let metadata = Some(json!({
                "kuvo": { "note": { "from": "Kuvo", "line": kuvo_store::message_origin::STUCK_COMMAND } }
            }));
            let _ = wake
                .tell(
                    session,
                    BoxMessage {
                        id,
                        text,
                        metadata,
                        from: "Kuvo",
                        words: kuvo_store::message_origin::STUCK_COMMAND,
                        steer: true,
                        files: vec![],
                    },
                )
                .await;
        }
        Ok(format!(
            "Stopped the command in “{title}” after {minutes} min: {}. The session continues.",
            first_line(&command.command)
        ))
    }
}

/// Whether a command is stuck now: its reason, since when, and whether Kuvo stopped it already.
fn command_stall(state: &CommandState, now: u64) -> Option<(StallReason, u64, bool)> {
    if let Some((stopped_at, reason)) = state.stopped {
        // (Its agent should let go of it soon after its processes went; if it doesn't, it's stuck.)
        return (now >= stopped_at.saturating_add(STOP_SETTLE.as_millis() as u64))
            .then(|| (reason.unwrap_or(StallReason::NoOutput), stopped_at, true));
    }
    if let Some(since) = state.unstarted {
        return (now.saturating_sub(since) >= NO_OUTPUT_STALL.as_millis() as u64)
            .then_some((StallReason::NoOutput, since, false));
    }
    let low_for = state.low_for();
    if state.output_known() {
        let quiet = now.saturating_sub(state.last_output_at);
        return (quiet >= NO_OUTPUT_STALL.as_millis() as u64
            && low_for >= CPU_LOW_WINDOW.as_millis() as u64)
            .then_some((StallReason::NoOutput, state.last_output_at, false));
    }
    // (Where its output isn't told while it runs, only its own processes idle for the whole stretch
    // say it; CPU is low only where they are known.)
    let since = state.low_since?.max(state.last_output_at);
    (low_for >= IDLE_COMMAND_STALL.as_millis() as u64)
        .then_some((StallReason::NoOutput, since, false))
}

fn tool_call_id(data: &Value) -> Option<String> {
    data.get("id")
        .or_else(|| data.get("callID"))
        .or_else(|| data.get("toolCallId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn produces_work(kind: &str) -> bool {
    matches!(
        kind,
        "session.execution.started"
            | "session.step.started"
            | "session.step.ended"
            | "session.step.failed"
            | "session.step.first-token"
            | "session.step.streamed"
            | "session.text.started"
            | "session.text.ended"
            | "session.reasoning.started"
            | "session.reasoning.ended"
            | "session.tool.input.started"
            | "session.tool.input.ended"
            | "session.tool.called"
            | "session.tool.progress"
            | "session.tool.success"
            | "session.tool.failed"
            | "session.compaction.started"
            | "session.compaction.ended"
            | "session.compaction.failed"
            | "session.retry.scheduled"
    )
}

fn minutes(ms: u64) -> u64 {
    ms.div_ceil(60_000).max(1)
}

fn tail_chars(text: &str, most: usize) -> String {
    let count = text.chars().count();
    if count <= most {
        return text.to_owned();
    }
    text.chars().skip(count - most).collect()
}

fn first_line(command: &str) -> &str {
    command.lines().find(|line| !line.trim().is_empty()).map(str::trim).unwrap_or(command.trim())
}

fn cpu_words(cpu_ms: Option<u64>, percent: Option<f64>, unsure: Option<&str>) -> String {
    let Some(cpu_ms) = cpu_ms else {
        return match unsure {
            Some(why) => format!("unknown, because {why}"),
            None => "unknown, as the system doesn’t say".to_owned(),
        };
    };
    let total = if cpu_ms >= 60_000 {
        format!("{:.1} min across its process tree", cpu_ms as f64 / 60_000.0)
    } else {
        format!("{:.1} s across its process tree", cpu_ms as f64 / 1000.0)
    };
    match percent {
        Some(percent) => format!("{total}, {percent:.1}% now"),
        None => format!("{total}; current use not known yet"),
    }
}

fn note_text(notice: &Due, title: &str) -> String {
    let minutes = minutes(notice.age_ms);
    let session = &notice.session;
    if notice.stall.reason == StallReason::Silent {
        return format!(
            "Session “{title}” (address {session}) is stuck: its agent has produced no tokens or tool calls for {minutes} min, and it waits for no command. Check it with list_sessions or read_conversation. If it is hung, stop_session ends the session."
        );
    }
    let command = notice.stall.command.as_deref().unwrap_or("");
    let id = notice.stall.command_id.as_deref().unwrap_or("");
    if notice.stall.after_stop {
        return format!(
            "Session “{title}” (address {session}) is still stuck: Kuvo stopped its command's processes {minutes} min ago, but its agent still waits on the command.\nCommand: {command}\nCommand id: {id}\nCheck it with read_conversation; stop_session ends the session."
        );
    }
    if notice.stall.unstarted {
        return format!(
            "Session “{title}” (address {session}) is stuck: its agent has waited {minutes} min on a command it never started, and asks nothing about it.\nCommand: {command}\nCommand id: {id}\nCheck it with read_conversation. No process runs for it, so stop_command can't end it; stop_session ends the session."
        );
    }
    let quiet = if notice.stall.output_known {
        format!(
            "its command has produced no new output for {minutes} min, and its process tree has used little CPU over the last {} min",
            CPU_LOW_WINDOW.as_secs() / 60
        )
    } else {
        format!(
            "its command's process tree has used little CPU for {minutes} min (its agent doesn't show what it prints until it ends)"
        )
    };
    let how = format!(
        "{quiet}. It may be a legitimate wait, for example on a slow download, a lock, or work it hands to another process (a container build, a remote shell, a build daemon), so check what it waits on before stopping it."
    );
    let output = if notice.output.trim().is_empty() {
        "(no output yet)".to_owned()
    } else {
        notice.output.clone()
    };
    let cpu = cpu_words(notice.cpu_ms, notice.cpu_percent, notice.unstoppable);
    let act = match notice.unstoppable {
        None => format!(
            "To stop just this command and let the session continue, call stop_command with session \"{session}\" and command \"{id}\". stop_session stays for ending the session."
        ),
        Some(why) => format!(
            "Kuvo can't stop just this command, because {why}. stop_session ends the session if it must be stopped."
        ),
    };
    format!(
        "Session “{title}” (address {session}) may be stuck: {how}\nCommand: {command}\nCommand id: {id}\nOutput so far ({total} bytes):\n{output}\nCPU so far: {cpu}.\n{act}",
        total = notice.output_total,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, ppid: u32, started_ms: u64, cpu_ms: Option<u64>) -> ProcessInfo {
        ProcessInfo {
            pid,
            ppid,
            cpu_ms,
            started_ms: Some(started_ms),
            identity: ProcessIdentity { pid, start_identity: format!("{started_ms}:{pid}") },
        }
    }

    fn command(id: &str, session: &str, started: u64) -> Command {
        Command {
            id: id.into(),
            running: true,
            command: "find ~".into(),
            title: None,
            cwd: "/work".into(),
            exit: None,
            session: session.into(),
            started,
            order: kuvo_agents::background::WorkOrder::next(),
            foreground: true,
        }
    }

    /// A holder that started its agent `agent` at `started`.
    fn holder(meta: Value, agent: u32, started: u64) -> Holder {
        Holder { process: row(1, 0, 1, None).identity, alone_for: alone_for(&meta), agent, started: Some(started) }
    }

    const T0: u64 = 1_700_000_000_000;

    #[test]
    fn a_process_its_agent_names_is_taken_only_while_it_is_the_one_named() {
        let table = Table::new(vec![row(500, 1, T0 - 60_000, Some(9)), row(600, 500, T0 + 100, Some(0))]);
        let ours = command("c1", "ses_a", T0);
        let said = CommandProcess { pid: Some(600), started: Some(T0 + 90), follows_output: true, ..Default::default() };
        assert_eq!(attribute(&ours, &said, &[], &[], &table), Origin::Sure(table.get(600).unwrap().identity.clone()));
        let replaced = CommandProcess { pid: Some(600), started: Some(T0 - 30_000), follows_output: true, ..Default::default() };
        assert!(matches!(attribute(&ours, &replaced, &[], &[], &table), Origin::Unsure(_)));
        let gone = CommandProcess { pid: Some(601), started: None, follows_output: true, ..Default::default() };
        assert!(matches!(attribute(&ours, &gone, &[], &[], &table), Origin::Unsure(_)));
        // With no start said, a process older than the command is never it.
        let old = Table::new(vec![row(600, 500, T0 - 60_000, Some(0))]);
        let unsaid = CommandProcess { pid: Some(600), ..Default::default() };
        assert!(matches!(attribute(&ours, &unsaid, &[], &[], &old), Origin::Unsure(_)));
        assert!(matches!(attribute(&ours, &unsaid, &[], &[], &table), Origin::Unsure(_)));
    }

    #[test]
    fn an_agent_process_of_its_own_gives_its_one_new_child() {
        let table = Table::new(vec![
            row(1, 0, 1, None),
            row(900, 1, T0 - 60_000, Some(0)),
            row(901, 900, T0 - 50_000, Some(0)), // a tool server it started long before
            row(902, 900, T0 + 300, Some(0)),
            row(903, 902, T0 + 310, Some(0)),
        ]);
        let holders = [holder(json!({"session": "ses_a", "turns": {"main": {"session": "ses_a"}}}), 900, T0 - 60_000)];
        let ours = command("c1", "ses_a", T0);
        assert_eq!(
            attribute(&ours, &CommandProcess::default(), &[], &holders, &table),
            Origin::Sure(row(902, 900, T0 + 300, None).identity)
        );
        assert_eq!(table.tree(&[902]).iter().map(|id| id.pid).collect::<Vec<_>>(), vec![902, 903]);
        // Another command of the same session started alongside: not sure which is which.
        let other = command("c2", "ses_a", T0 + 200);
        assert!(matches!(
            attribute(&ours, &CommandProcess::default(), &[ours.clone(), other], &holders, &table),
            Origin::Unsure(_)
        ));
        // Two new children: not sure either.
        let two = Table::new(vec![
            row(1, 0, 1, None),
            row(900, 1, T0 - 60_000, Some(0)),
            row(902, 900, T0 + 300, Some(0)),
            row(904, 900, T0 + 400, Some(0)),
        ]);
        assert!(matches!(
            attribute(&ours, &CommandProcess::default(), &[], &holders, &two),
            Origin::Unsure(_)
        ));
    }

    /// The agent's PID now belongs to a process started long after its holder started the agent
    /// (the agent ended, its number was reused): that process's new child is never the command.
    /// Nor where the system won't say when the process on it started.
    #[test]
    fn a_reused_agent_pid_gives_no_process() {
        let meta = json!({"session": "ses_a", "turns": {"main": {"session": "ses_a"}}});
        let ours = command("c1", "ses_a", T0);
        let reused = Table::new(vec![
            row(1, 0, 1, None),
            row(900, 1, T0 - 600_000, Some(0)),
            row(902, 900, T0 + 300, Some(0)),
        ]);
        let held_long_before = [holder(meta.clone(), 900, T0 - 7_200_000)];
        assert!(matches!(
            attribute(&ours, &CommandProcess::default(), &[], &held_long_before, &reused),
            Origin::Unsure(_)
        ));
        let mut unknown = row(900, 1, T0 - 600_000, Some(0));
        unknown.started_ms = None;
        let unknown = Table::new(vec![unknown, row(902, 900, T0 + 300, Some(0))]);
        let held = [holder(meta.clone(), 900, T0 - 600_000)];
        assert!(matches!(
            attribute(&ours, &CommandProcess::default(), &[], &held, &unknown),
            Origin::Unsure(_)
        ));
        // The agent it started is still on it: its new child is the command.
        assert_eq!(
            attribute(&ours, &CommandProcess::default(), &[], &held, &reused),
            Origin::Sure(row(902, 900, T0 + 300, None).identity)
        );
    }

    /// A shared app-server's holder (Codex-shaped: its turns name two conversations) gives
    /// neither conversation a process, even its new children.
    #[test]
    fn a_shared_holder_naming_two_sessions_gives_neither_a_process() {
        let table = Table::new(vec![
            row(700, 1, T0 - 60_000, Some(0)),
            row(701, 700, T0 + 300, Some(0)),
        ]);
        let codex = json!({
            "provider": "codex@x", "fence": "", "fenced": false,
            "turns": { "thr_a": {"session": "ses_a", "turn": "t1"}, "thr_b": {"session": "ses_b", "turn": "t2"} }
        });
        let holders = [holder(codex.clone(), 700, T0 - 60_000)];
        for session in ["ses_a", "ses_b"] {
            let ours = command("c1", session, T0);
            assert!(matches!(
                attribute(&ours, &CommandProcess::default(), &[], &holders, &table),
                Origin::Unsure(_)
            ));
        }
        // Even one naming its own session beside another's.
        let mixed = json!({"session": "ses_a", "turns": {"x": {"session": "ses_a"}, "y": {"session": "ses_b"}}});
        assert_eq!(alone_for(&mixed), None);
        let background = json!({"session": "ses_a", "backgroundSessions": {"ses_b": {}}});
        assert_eq!(alone_for(&background), None);
        let acp = json!({"kind": "antigravity", "turns": {}, "sessions": {}});
        assert_eq!(alone_for(&acp), None);
        assert_eq!(alone_for(&json!({"session": "ses_a", "turns": {}})), Some("ses_a".into()));
    }

    /// A process that names a PID as its parent but started before the process now holding that
    /// PID is an orphan of an ended one (Windows keeps the dead parent's PID): never in the tree.
    #[test]
    fn a_reused_parent_pid_takes_no_orphans_into_the_tree() {
        let table = Table::new(vec![
            row(4, 1, T0 - 600_000, Some(0)),  // the box, say: older than the command
            row(902, 1, T0 + 300, Some(0)),    // the command, on a reused PID
            row(903, 902, T0 + 310, Some(0)),  // what it started
            row(950, 902, T0 - 60_000, Some(0)), // orphan of the PID's earlier owner
            row(951, 950, T0 - 50_000, Some(0)),
        ]);
        let pids = |tree: Vec<ProcessIdentity>| tree.iter().map(|id| id.pid).collect::<Vec<_>>();
        assert_eq!(pids(table.tree(&[902])), vec![902, 903]);
        assert!(!process::started_under(&table.rows[3], &table.rows[1]));
        assert!(process::started_under(&table.rows[2], &table.rows[1]));
        // Started in the same millisecond as its parent is still its child.
        let same = row(904, 902, T0 + 300, Some(0));
        assert!(process::started_under(&same, &table.rows[1]));
    }

    #[test]
    fn cpu_a_process_wont_say_is_unknown_not_none() {
        let table = Table::new(vec![row(10, 1, T0, Some(5)), row(11, 10, T0, None)]);
        assert_eq!(table.cpu_of(&table.tree(&[10])), None);
        assert_eq!(table.cpu_of(&table.tree(&[11])), None);
        let known = Table::new(vec![row(10, 1, T0, Some(5)), row(11, 10, T0, Some(7))]);
        assert_eq!(known.cpu_of(&known.tree(&[10])), Some(12));
    }

    #[test]
    fn low_cpu_counts_from_the_last_busy_moment_with_one_tree() {
        let tree = vec![ProcessIdentity { pid: 1, start_identity: "a".into() }];
        let at = |minutes: u64, cpu_ms: u64| CpuSample { at: T0 + minutes * 60_000, cpu_ms, tree: tree.clone() };
        let run = |samples: &[CpuSample]| {
            samples.windows(2).fold(None, |since, pair| low_since(Some(&pair[0]), since, &pair[1]))
        };
        assert_eq!(run(&[at(0, 0), at(3, 100), at(6, 200)]), Some(T0));
        assert_eq!(run(&[at(0, 0)]), None, "one sample says nothing");
        assert_eq!(run(&[at(0, 0), at(3, 100), at(4, 30_000), at(6, 30_100)]), Some(T0 + 4 * 60_000));
        let other = CpuSample { tree: vec![ProcessIdentity { pid: 2, start_identity: "b".into() }], ..at(6, 200) };
        assert_eq!(low_since(Some(&at(3, 100)), Some(T0), &other), None, "a changed tree is activity");
    }
}
