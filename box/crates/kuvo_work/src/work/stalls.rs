//! A stuck session check: a running turn's command that prints nothing while using almost no
//! CPU, a command far past ordinary length, or an agent that produces nothing at all for a long
//! time. Samples stay local while a turn runs; only when a stall begins (or grows a lot) does
//! Kuvo wake the session's overseer (its starter, or the bot it reports to), or tell the user if
//! the user started it, with the facts and a way to stop just that command.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use kuvo_agents::background::{Background, Printed};
use kuvo_engine::{BoxMessage, Engine, WakeEngine};
use kuvo_os::process::{self, ProcessIdentity, ProcessInfo};
use kuvo_store::now_ms_u64;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::notices::{Notice, Notices};

/// A command with no new output for this long, using almost no CPU, is stalled.
pub const NO_OUTPUT_STALL: Duration = Duration::from_secs(10 * 60);
/// Across its process tree, this much CPU (percent of one core) is almost none.
pub const ALMOST_NO_CPU_PERCENT: f64 = 2.0;
/// A command running longer than this is stalled even while it stays busy.
pub const LONG_COMMAND: Duration = Duration::from_secs(60 * 60);
/// A turn producing no tokens or tool calls for this long, with no command running, is stalled.
pub const SILENT_TURN: Duration = Duration::from_secs(10 * 60);
/// How often a running turn is sampled locally.
pub const SAMPLE_EVERY: Duration = Duration::from_secs(15);
/// Tell the overseer again only once the stall's age has grown by this factor.
pub const REPEAT_GROWTH: u64 = 4;
/// How much of the command's output the wake note carries.
const OUTPUT_TAIL_CHARS: usize = 1_200;
/// How long the stop tool waits between asking a command's tree to stop and killing it.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// What a stall is, in the box's words.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StallReason {
    NoOutput,
    LongRunning,
    Silent,
}

impl StallReason {
    fn words(self) -> &'static str {
        match self {
            Self::NoOutput => "Stuck: command has no new output",
            Self::LongRunning => "Stuck: command has run far too long",
            Self::Silent => "Stuck: agent has produced nothing",
        }
    }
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

#[derive(Clone)]
struct StallState {
    key: String,
    reason: StallReason,
    since: u64,
    at: u64,
    command_id: Option<String>,
    command: Option<String>,
    output: String,
    output_total: u64,
    cpu_ms: u64,
    cpu_percent: f64,
    /// The stall's age when last told; none until told.
    notified_age: Option<u64>,
    /// How many times it was told, and the occurrence for the next note.
    rounds: u32,
}

impl StallState {
    fn new(
        key: String,
        reason: StallReason,
        since: u64,
        at: u64,
        command_id: Option<String>,
        command: Option<String>,
        output: String,
        output_total: u64,
        cpu_ms: u64,
        cpu_percent: f64,
    ) -> Self {
        Self {
            key,
            reason,
            since,
            at,
            command_id,
            command,
            output,
            output_total,
            cpu_ms,
            cpu_percent,
            notified_age: None,
            rounds: 0,
        }
    }

    fn view(&self) -> StallView {
        StallView {
            reason: self.reason,
            since: self.since,
            at: self.at,
            command: self.command.clone(),
            command_id: self.command_id.clone(),
            words: self.reason.words().to_owned(),
        }
    }
}

struct CommandState {
    session: String,
    command: String,
    started: u64,
    last_output_at: u64,
    last_output: String,
    last_output_total: u64,
    observed_output: bool,
    cpu_ms: u64,
    cpu_percent: f64,
    last_sample_at: u64,
    tree: Vec<ProcessIdentity>,
    stopped: bool,
    stall: Option<StallState>,
}

impl CommandState {
    fn new(command: &kuvo_agents::background::Command, output: Option<&Printed>, now: u64) -> Self {
        let observed = output.is_some();
        let (text, total) = output
            .map(|printed| (printed.output.clone(), printed.total))
            .unwrap_or_default();
        let last_output_at = if observed && !text.is_empty() { now } else { command.started };
        Self {
            session: command.session.clone(),
            command: command.command.clone(),
            started: command.started,
            last_output_at,
            last_output: text,
            last_output_total: total,
            observed_output: observed,
            cpu_ms: 0,
            cpu_percent: 0.0,
            last_sample_at: now,
            tree: Vec::new(),
            stopped: false,
            stall: None,
        }
    }

    fn observe_output(&mut self, printed: &Printed, now: u64) {
        if !self.observed_output {
            self.observed_output = true;
            self.last_output = printed.output.clone();
            self.last_output_total = printed.total;
            if !printed.output.is_empty() {
                self.last_output_at = now;
            }
            return;
        }
        if printed.total != self.last_output_total || printed.output != self.last_output {
            self.last_output_at = now;
            self.last_output = printed.output.clone();
            self.last_output_total = printed.total;
        }
    }

    fn output_tail(&self) -> String {
        tail_chars(&self.last_output, OUTPUT_TAIL_CHARS)
    }

    fn stall_key(&self, command_id: &str, since: u64) -> String {
        format!("command:{command_id}:{}:{since}", self.started)
    }
}

struct SessionState {
    last_activity: u64,
    stall: Option<StallState>,
}

#[derive(Default)]
struct Tracker {
    commands: HashMap<String, CommandState>,
    sessions: HashMap<String, SessionState>,
    activity: HashMap<String, u64>,
    written: Option<String>,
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

impl Inner {
    fn notify_path(&self) -> &Path {
        &self.path
    }
}

/// Locally checks running sessions for stalls, publishes them, and wakes those who oversee them.
#[derive(Clone)]
pub struct Stalls {
    inner: Arc<Inner>,
}

struct PendingNotice {
    session: String,
    title: String,
    reason: StallReason,
    since: u64,
    command_id: Option<String>,
    command: Option<String>,
    output: String,
    output_total: u64,
    cpu_ms: u64,
    cpu_percent: f64,
    key: String,
    round: u32,
    age_ms: u64,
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
        Self {
            inner: Arc::new(Inner {
                home: self.inner.home.clone(),
                notices: self.inner.notices.clone(),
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

    /// Starts the local sampling loop: no timer runs while no session has a turn.
    pub fn start(&self) -> tokio::task::JoinHandle<()> {
        let stalls = self.clone();
        tokio::spawn(async move {
            stalls.clear_visible();
            let mut running = stalls
                .inner
                .engine
                .agent_source()
                .and_then(|source| source.running_changes());
            let mut background = stalls.background().map(|background| background.changes());
            let mut events = stalls.inner.engine.agent_events();
            let mut next_sample: Option<tokio::time::Instant> = None;
            loop {
                let active = !stalls.inner.engine.running_sessions().is_empty();
                if active && next_sample.is_none() {
                    next_sample = Some(tokio::time::Instant::now() + SAMPLE_EVERY);
                    stalls.check_at(now_ms_u64()).await;
                } else if !active && next_sample.is_some() {
                    next_sample = None;
                    stalls.check_at(now_ms_u64()).await;
                }
                let mut sample_now = false;
                tokio::select! {
                    changed = async {
                        match &mut running {
                            Some(changed) => changed.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        sample_now = true;
                        if changed.is_err() { running = None; }
                    }
                    changed = async {
                        match &mut background {
                            Some(changed) => changed.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        sample_now = true;
                        if changed.is_err() { background = None; }
                    }
                    event = async {
                        match &mut events {
                            Some(events) => events.recv().await,
                            None => std::future::pending().await,
                        }
                    } => match event {
                        Ok(event) => stalls.note_event(&event.session, event.kind, now_ms_u64()),
                        Err(kuvo_engine::NotHeard::Missed) => stalls.clear_activity(now_ms_u64()),
                        Err(kuvo_engine::NotHeard::Closed) => events = None,
                    },
                    () = async {
                        match next_sample {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        sample_now = true;
                    }
                }
                let now_active = !stalls.inner.engine.running_sessions().is_empty();
                if sample_now {
                    if now_active {
                        stalls.check_at(now_ms_u64()).await;
                        next_sample = Some(tokio::time::Instant::now() + SAMPLE_EVERY);
                    } else {
                        next_sample = None;
                        stalls.check_at(now_ms_u64()).await;
                    }
                }
            }
        })
    }

    fn publish_visible(&self) {
        let (text, write) = {
            let mut tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
            let mut visible = BTreeMap::new();
            for session in tracker.sessions.keys() {
                let command_stall = tracker
                    .commands
                    .values()
                    .filter(|command| command.session == *session)
                    .filter_map(|command| command.stall.as_ref())
                    .min_by_key(|stall| stall.at)
                    .map(StallState::view);
                let silent = tracker
                    .sessions
                    .get(session)
                    .and_then(|state| state.stall.as_ref())
                    .map(StallState::view);
                if let Some(view) = command_stall.or(silent) {
                    visible.insert(session.clone(), view);
                }
            }
            let text = visible_text(&visible);
            if tracker.written.as_deref() == Some(text.as_str()) {
                (text, false)
            } else {
                tracker.written = Some(text.clone());
                (text, true)
            }
        };
        if write {
            if let Some(parent) = self.inner.notify_path().parent() {
                let _ = kuvo_store::files::create_private_dirs(parent);
            }
            let _ = kuvo_store::files::write_atomic(self.inner.notify_path(), text.as_bytes());
        }
    }

    fn clear_visible(&self) {
        let mut tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
        tracker.written = Some("{}".to_owned());
        drop(tracker);
        if let Some(parent) = self.inner.notify_path().parent() {
            let _ = kuvo_store::files::create_private_dirs(parent);
        }
        let _ = kuvo_store::files::write_atomic(self.inner.notify_path(), b"{}\n");
    }

    /// Called for each agent event (in tests and by the resident's follower).
    pub fn note_event(&self, session: &str, kind: &str, now: u64) {
        if !produces_work(kind) {
            return;
        }
        let mut tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
        tracker.activity.insert(session.to_owned(), now);
        if let Some(state) = tracker.sessions.get_mut(session) {
            if now >= state.last_activity {
                state.last_activity = now;
                state.stall = None;
            }
        }
    }

    fn clear_activity(&self, now: u64) {
        let mut tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
        for state in tracker.sessions.values_mut() {
            state.last_activity = now;
            state.stall = None;
        }
    }

    /// One sample now (`now` is Unix milliseconds): update local state, publish visible stalls and
    /// deliver any notice that is due.
    pub async fn check_at(&self, now: u64) {
        let Some(background) = self.background() else {
            return;
        };
        let commands: Vec<kuvo_agents::background::Command> = background
            .commands()
            .into_iter()
            .filter(|command| command.running && command.foreground)
            .collect();
        let mut outputs = HashMap::new();
        for command in &commands {
            if let Some(printed) = background.printed(&command.id).await {
                outputs.insert(command.id.clone(), printed);
            }
        }
        let probe = self.inner.probe.clone();
        let table = tokio::task::spawn_blocking(move || probe.table().unwrap_or_default())
            .await
            .unwrap_or_default();
        let engine = self.inner.engine.clone();
        let running = engine.running_sessions();
        let mut asking = HashSet::new();
        let work = engine.work_engine();
        for session in running.iter() {
            if let Some((permissions, questions)) = work.asks(session).await
                && (!permissions.is_empty() || !questions.is_empty())
            {
                asking.insert(session.clone());
            }
        }
        let current: HashSet<String> = commands.iter().map(|command| command.id.clone()).collect();
        let mut pending = Vec::new();
        let mut visible = BTreeMap::new();
        let write;
        {
            let mut tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
            tracker
                .sessions
                .retain(|session, _| running.contains(session));
            tracker.commands.retain(|id, state| {
                current.contains(id)
                    && running.contains(&state.session)
                    && commands.iter().any(|command| {
                        &command.id == id && command.session == state.session
                    })
            });
            tracker
                .activity
                .retain(|_, at| now.saturating_sub(*at) < 86_400_000);
            for command in &commands {
                let entry = tracker
                    .commands
                    .entry(command.id.clone())
                    .or_insert_with(|| CommandState::new(command, outputs.get(&command.id), now));
                if let Some(printed) = outputs.get(&command.id) {
                    entry.observe_output(printed, now);
                }
                let tree = locate_tree(
                    &self.inner.home,
                    &command.session,
                    &command.command,
                    command.started,
                    &entry.tree,
                    &table,
                );
                let cpu_ms = cpu_of(&tree, &table);
                let wall = now.saturating_sub(entry.last_sample_at);
                let cpu_percent = if tree.is_empty() {
                    0.0
                } else if wall > 0 && !entry.tree.is_empty() && cpu_ms >= entry.cpu_ms {
                    ((cpu_ms - entry.cpu_ms) as f64 / wall as f64) * 100.0
                } else {
                    entry.cpu_percent
                };
                entry.tree = tree;
                entry.cpu_ms = cpu_ms;
                entry.cpu_percent = cpu_percent;
                entry.last_sample_at = now;
                let age = now.saturating_sub(command.started);
                let silent = now.saturating_sub(entry.last_output_at);
                let condition = if entry.stopped {
                    None
                } else if silent >= NO_OUTPUT_STALL.as_millis() as u64
                    && entry.cpu_percent <= ALMOST_NO_CPU_PERCENT
                {
                    Some((StallReason::NoOutput, entry.last_output_at))
                } else if age >= LONG_COMMAND.as_millis() as u64 {
                    Some((StallReason::LongRunning, command.started))
                } else {
                    None
                };
                match condition {
                    Some((reason, since)) => {
                        let tail = entry.output_tail();
                        let total = entry.last_output_total;
                        let (cpu, percent) = (entry.cpu_ms, entry.cpu_percent);
                        if entry.stall.is_none() {
                            let key = entry.stall_key(&command.id, since);
                            entry.stall = Some(StallState::new(
                                key,
                                reason,
                                since,
                                now,
                                Some(command.id.clone()),
                                Some(command.command.clone()),
                                tail,
                                total,
                                cpu,
                                percent,
                            ));
                        } else if let Some(stall) = &mut entry.stall {
                            stall.reason = reason;
                            stall.output = tail;
                            stall.output_total = total;
                            stall.cpu_ms = cpu;
                            stall.cpu_percent = percent;
                        }
                    }
                    None => entry.stall = None,
                }
            }
            for session in running.iter() {
                let session_activity = tracker.activity.get(session).copied();
                let state = tracker
                    .sessions
                    .entry(session.clone())
                    .or_insert_with(|| SessionState {
                        last_activity: session_activity.unwrap_or(now),
                        stall: None,
                    });
                if let Some(at) = session_activity {
                    state.last_activity = state.last_activity.max(at);
                }
                let has_command = commands.iter().any(|command| &command.session == session);
                if has_command || asking.contains(session) {
                    state.stall = None;
                    continue;
                }
                let silent = now.saturating_sub(state.last_activity);
                if silent >= SILENT_TURN.as_millis() as u64 {
                    let since = state.last_activity;
                    if state.stall.as_ref().is_none_or(|stall| stall.since != since) {
                        let key = format!("silent:{session}:{since}");
                        state.stall = Some(StallState::new(
                            key,
                            StallReason::Silent,
                            since,
                            now,
                            None,
                            None,
                            String::new(),
                            0,
                            0,
                            0.0,
                        ));
                    }
                } else {
                    state.stall = None;
                }
            }
            let mut stalls: BTreeMap<String, StallState> = BTreeMap::new();
            for (session, state) in &tracker.sessions {
                let command_stall = tracker
                    .commands
                    .values()
                    .filter(|command| command.session == *session)
                    .filter_map(|command| command.stall.as_ref().map(|stall| (command, stall)))
                    .min_by_key(|(_, stall)| stall.at)
                    .map(|(_, stall)| stall.clone());
                if let Some(stall) = command_stall.or_else(|| state.stall.clone()) {
                    stalls.insert(session.clone(), stall);
                }
            }
            for (session, stall) in &stalls {
                visible.insert(session.clone(), stall.view());
                let age = now.saturating_sub(stall.since);
                let due = match stall.notified_age {
                    None => true,
                    Some(last) => age >= last.saturating_mul(REPEAT_GROWTH),
                };
                if due {
                    pending.push(PendingNotice {
                        session: session.clone(),
                        title: "New Session".to_owned(),
                        reason: stall.reason,
                        since: stall.since,
                        command_id: stall.command_id.clone(),
                        command: stall.command.clone(),
                        output: if stall.reason == StallReason::Silent {
                            String::new()
                        } else {
                            stall.output.clone()
                        },
                        output_total: stall.output_total,
                        cpu_ms: stall.cpu_ms,
                        cpu_percent: stall.cpu_percent,
                        key: stall.key.clone(),
                        round: stall.rounds,
                        age_ms: age,
                    });
                }
            }
            write = if tracker.written.as_deref() == Some(visible_text(&visible).as_str()) {
                None
            } else {
                let text = visible_text(&visible);
                tracker.written = Some(text.clone());
                Some(text)
            };
        }
        if let Some(text) = write {
            if let Some(parent) = self.inner.notify_path().parent() {
                let _ = kuvo_store::files::create_private_dirs(parent);
            }
            let _ = kuvo_store::files::write_atomic(self.inner.notify_path(), text.as_bytes());
        }
        for mut notice in pending {
            if let Some(title) = self.title_of(&notice.session).await {
                notice.title = title;
            }
            if self.deliver(&notice).await {
                self.mark_notified(&notice, now);
            }
        }
    }

    async fn title_of(&self, session: &str) -> Option<String> {
        let data = self.inner.engine.work_engine().session_data(session).await.ok()?;
        Some(
            data["title"]
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or("New Session")
                .to_owned(),
        )
    }

    fn mark_notified(&self, notice: &PendingNotice, now: u64) {
        let age = now.saturating_sub(notice.since);
        let mut tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(command_id) = &notice.command_id
            && let Some(command) = tracker.commands.get_mut(command_id)
            && let Some(stall) = command.stall.as_mut()
            && stall.key == notice.key
        {
            stall.notified_age = Some(age);
            stall.rounds = stall.rounds.saturating_add(1);
            return;
        }
        if let Some(state) = tracker.sessions.get_mut(&notice.session)
            && let Some(stall) = state.stall.as_mut()
            && stall.key == notice.key
        {
            stall.notified_age = Some(age);
            stall.rounds = stall.rounds.saturating_add(1);
        }
    }

    async fn deliver(&self, notice: &PendingNotice) -> bool {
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
        let text = note_text(notice, title);
        let summary = match notice.reason {
            StallReason::NoOutput | StallReason::LongRunning => {
                format!("Stuck command in {title}")
            }
            StallReason::Silent => format!("{title} is stuck with no activity"),
        };
        if let Some(starter) = overseer(&self.inner.home, &data).await
            && let Some(wake) = self.inner.engine.agents_wake_engine()
            && wakes_starter(&wake, &self.inner.engine, &starter).await
        {
            let occurrence = format!("stall:{}:{}", notice.key, notice.round);
            if wake.deliver(&starter, &occurrence, &text, Some(&summary)).await.is_ok() {
                return true;
            }
        }
        let reason = match notice.reason {
            StallReason::NoOutput => "No new output and almost no CPU",
            StallReason::LongRunning => "Running far too long",
            StallReason::Silent => "No tokens or tool calls",
        };
        let age_minutes = ((notice.age_ms + 59_999) / 60_000).max(1);
        let body = match (notice.reason, notice.command.as_deref()) {
            (StallReason::Silent, _) => format!(
                "Its agent has produced nothing for {age_minutes} min with no command running."
            ),
            (_, Some(command)) => format!(
                "Command for {age_minutes} min (CPU {}): {}",
                cpu_words(notice.cpu_ms, notice.cpu_percent),
                first_line(command)
            ),
            _ => format!("Stuck for {age_minutes} min."),
        };
        let mut extra = Map::new();
        extra.insert("session".into(), json!(notice.session));
        extra.insert("reason".into(), json!(notice.reason));
        if let Some(command) = &notice.command {
            extra.insert("command".into(), json!(command));
        }
        if let Some(id) = &notice.command_id {
            extra.insert("commandId".into(), json!(id));
        }
        self.inner.notices.tell(Notice {
            title: format!("{title} is stuck"),
            subtitle: Some(reason.to_owned()),
            body: Some(body),
            category: "blocked".to_owned(),
            thread: Some(notice.session.clone()),
            data: extra,
        })
    }

    /// Stops only the stuck command of `session` (its process tree), not the session, and tells
    /// its agent inside the turn to carry on. `selector` is a command id or command text; none
    /// picks the stalled command or the only running foreground command.
    pub async fn stop_command(
        &self,
        session: &str,
        title: &str,
        selector: Option<&str>,
    ) -> Result<String, String> {
        let Some(background) = self.background() else {
            return Err("Kuvo can’t see this session’s commands now.".into());
        };
        let command = {
            let tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
            let mut choices: Vec<kuvo_agents::background::Command> = background
                .commands()
                .into_iter()
                .filter(|command| command.running && command.foreground && command.session == session)
                .collect();
            if let Some(selector) = selector.map(str::trim).filter(|text| !text.is_empty()) {
                choices.retain(|command| {
                    command.id == selector || command.command.trim() == selector
                });
            } else if let Some(stalled) = tracker
                .commands
                .values()
                .find(|state| state.session == session && state.stall.is_some())
                .and_then(|state| {
                    choices
                        .iter()
                        .find(|command| command.command == state.command && command.started == state.started)
                        .cloned()
                })
            {
                choices = vec![stalled];
            }
            match choices.as_slice() {
                [] => {
                    return Err(if selector.is_some() {
                        format!("There’s no running command like that in “{title}”.")
                    } else {
                        format!("There’s no running command in “{title}”.")
                    });
                }
                [one] => one.clone(),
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
        let known = {
            let tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
            tracker
                .commands
                .get(&command.id)
                .map(|state| state.tree.clone())
                .unwrap_or_default()
        };
        let probe = self.inner.probe.clone();
        let table = {
            let probe = probe.clone();
            tokio::task::spawn_blocking(move || probe.table().unwrap_or_default())
                .await
                .unwrap_or_default()
        };
        let mut tree = locate_tree(
            &self.inner.home,
            session,
            &command.command,
            command.started,
            &known,
            &table,
        );
        if tree.is_empty() {
            // (The process snapshot may lag a just-started command; keep only if nothing found.)
            if known.is_empty() {
                return Err(format!(
                    "Couldn’t find the command’s process in “{title}”. It may have ended already."
                ));
            }
            tree = known;
        }
        let identities = tree;
        let stopped = {
            let identities = identities.clone();
            tokio::task::spawn_blocking(move || probe.stop(&identities, STOP_GRACE))
                .await
                .map_err(|error| error.to_string())?
        };
        if stopped.is_err() && identities.iter().any(|id| id.state() == process::ProcessState::Live) {
            return Err(format!("Kuvo couldn’t stop the command in “{title}”."));
        }
        let started = command.started;
        let elapsed = now_ms_u64().saturating_sub(started);
        let minutes = ((elapsed + 59_999) / 60_000).max(1);
        let reason = {
            let mut tracker = self.inner.state.lock().unwrap_or_else(|error| error.into_inner());
            let reason = tracker
                .commands
                .get_mut(&command.id)
                .map(|state| {
                    state.stopped = true;
                    let reason = state.stall.as_ref().map(|stall| stall.reason);
                    state.stall = None;
                    reason
                })
                .flatten();
            if let Some(state) = tracker.sessions.get_mut(session) {
                if state.stall.is_some() {
                    state.stall = None;
                }
            }
            reason
        };
        self.publish_visible();
        if let Some(wake) = self.inner.engine.agents_wake_engine() {
            let text = match reason {
                Some(StallReason::NoOutput) => format!(
                    "Kuvo stopped the command after {minutes} minutes without output. Carry on with the task."
                ),
                Some(StallReason::LongRunning) => format!(
                    "Kuvo stopped the command after it ran for {minutes} minutes. Carry on with the task."
                ),
                _ => format!(
                    "Kuvo stopped the command after {minutes} minutes. Carry on with the task."
                ),
            };
            let id = wake
                .message_id()
                .unwrap_or_else(|_| format!("msg_stop_{}", command.id));
            let metadata = Some(json!({
                "kuvo": { "note": { "from": "Kuvo", "line": "Stopped a stuck command" } }
            }));
            let _ = wake
                .tell(
                    session,
                    BoxMessage {
                        id,
                        text,
                        metadata,
                        from: "Kuvo",
                        words: "Stopped a stuck command",
                        steer: true,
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

fn visible_text(visible: &BTreeMap<String, StallView>) -> String {
    let mut text = serde_json::to_string(visible).unwrap_or_else(|_| "{}".to_owned());
    text.push('\n');
    text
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

fn tail_chars(text: &str, most: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= most {
        return text.to_owned();
    }
    chars[chars.len() - most..].iter().collect()
}

fn first_line(command: &str) -> &str {
    command.lines().find(|line| !line.trim().is_empty()).map(str::trim).unwrap_or(command.trim())
}

fn cpu_words(cpu_ms: u64, percent: f64) -> String {
    if cpu_ms >= 60_000 {
        format!("{:.1} min across its process tree, {:.1}% now", cpu_ms as f64 / 60_000.0, percent)
    } else {
        format!("{:.1} s across its process tree, {:.1}% now", cpu_ms as f64 / 1000.0, percent)
    }
}

fn note_text(notice: &PendingNotice, title: &str) -> String {
    let age_minutes = ((notice.age_ms + 59_999) / 60_000).max(1);
    match notice.reason {
        StallReason::Silent => format!(
            "Session “{title}” (address {}) is stuck: its agent has produced no tokens or tool calls for {age_minutes} min, with no command running. Check it with list_sessions or read_conversation. If it is hung, stop_session ends the session.",
            notice.session
        ),
        StallReason::NoOutput | StallReason::LongRunning => {
            let command = notice.command.as_deref().unwrap_or("");
            let id = notice.command_id.as_deref().unwrap_or("");
            let how = match notice.reason {
                StallReason::NoOutput => format!(
                    "its command has produced no new output for {age_minutes} min and its process tree is using almost no CPU."
                ),
                _ => format!(
                    "its command has been running for {age_minutes} min, far past ordinary length, even if still busy."
                ),
            };
            let output = if notice.output.trim().is_empty() {
                "(no output yet)".to_owned()
            } else {
                notice.output.clone()
            };
            format!(
                "Session “{title}” (address {session}) is stuck: {how}\nCommand: {command}\nCommand id: {id}\nOutput so far ({total} bytes):\n{output}\nCPU so far: {cpu}.\nTo stop just this command and let the session continue, call stop_command with session \"{session}\" and command \"{id}\". stop_session stays for ending the session.",
                session = notice.session,
                total = notice.output_total,
                cpu = cpu_words(notice.cpu_ms, notice.cpu_percent),
            )
        }
    }
}

async fn wakes_starter(wake: &WakeEngine, _engine: &Engine, starter: &str) -> bool {
    wake.session(starter).await.ok().flatten().is_some()
}

/// Who to wake about `session`: the session or bot that started it, its parent for a subagent,
/// or the bot it reports to; none for a session the user started (then the user is told).
async fn overseer(home: &Path, data: &Value) -> Option<String> {
    let local = |id: &str| {
        let id = id.to_owned();
        async move {
            // Checked by the caller through `wake.session` before delivery.
            Some(id)
        }
    };
    if let Some(starter) = data["metadata"]["kuvo"]["startedBy"]
        .as_str()
        .filter(|id| !id.is_empty())
    {
        return local(starter).await;
    }
    if let Some(parent) = data["parentID"].as_str().filter(|id| !id.is_empty()) {
        return local(parent).await;
    }
    if let Some(bot) = data["metadata"]["kuvo"]["by"]["bot"].as_str().filter(|id| !id.is_empty()) {
        let session = std::fs::read_to_string(home.join("bots").join(bot).join("session")).ok();
        if let Some(session) = session.map(|text| text.trim().to_owned()).filter(|id| !id.is_empty()) {
            return Some(session);
        }
    }
    None
}

fn cpu_of(tree: &[ProcessIdentity], table: &[ProcessInfo]) -> u64 {
    table
        .iter()
        .filter(|row| tree.iter().any(|known| known.pid == row.pid && known == &row.identity))
        .map(|row| row.cpu_ms)
        .sum()
}

/// The processes of `command` as they are now. `known` are the identities seen before; while
/// they remain live, their current descendants are included. Otherwise a new matching process
/// under the session's agent process is found by its command text and start time.
fn locate_tree(
    home: &Path,
    session: &str,
    command: &str,
    started: u64,
    known: &[ProcessIdentity],
    table: &[ProcessInfo],
) -> Vec<ProcessIdentity> {
    let by_pid: HashMap<u32, &ProcessInfo> = table.iter().map(|row| (row.pid, row)).collect();
    let children: HashMap<u32, Vec<u32>> = {
        let mut map: HashMap<u32, Vec<u32>> = HashMap::new();
        for row in table {
            map.entry(row.ppid).or_default().push(row.pid);
        }
        map
    };
    let includes = |pid: u32| by_pid.contains_key(&pid);
    let mut roots: Vec<u32> = Vec::new();
    if !known.is_empty() {
        for row in table {
            if known.iter().any(|identity| identity == &row.identity) {
                roots.push(row.pid);
            }
        }
        if roots.is_empty() {
            return Vec::new();
        }
    } else {
        let agent_roots = agent_root_pids(home, session);
        let present: Vec<u32> = agent_roots.into_iter().filter(|pid| includes(*pid)).collect();
        let text = command.trim();
        if text.is_empty() {
            return Vec::new();
        }
        let matching = |row: &&ProcessInfo| {
            row.pid != std::process::id()
                && !present.contains(&row.pid)
                && row.command.contains(text)
                && row
                    .started_ms
                    .is_none_or(|at| at.saturating_add(2_000) >= started)
        };
        let under_root = |row: &&ProcessInfo| {
            if present.is_empty() {
                return true;
            }
            let mut at = Some(row.ppid);
            for _ in 0..64 {
                let Some(pid) = at else { return false };
                if present.contains(&pid) {
                    return true;
                }
                if pid == 0 || pid == row.pid {
                    return false;
                }
                at = by_pid.get(&pid).map(|parent| parent.ppid);
            }
            false
        };
        let choose = |only_under_root: bool| -> Option<u32> {
            let mut candidates: Vec<(u32, u64)> = table
                .iter()
                .filter(|row| matching(row))
                .filter(|row| !only_under_root || under_root(row))
                .map(|row| {
                    let distance = row
                        .started_ms
                        .map(|at| at.abs_diff(started))
                        .unwrap_or(u64::MAX);
                    (row.pid, distance)
                })
                .collect();
            candidates.sort_by_key(|(_, distance)| *distance);
            candidates.first().map(|(pid, _)| *pid)
        };
        let found = choose(true).or_else(|| {
            if present.is_empty() {
                None
            } else {
                choose(false)
            }
        });
        if let Some(pid) = found {
            roots.push(pid);
        }
    }
    let mut pids = Vec::new();
    let mut queue = roots;
    let mut seen = HashSet::new();
    while let Some(pid) = queue.pop() {
        if !seen.insert(pid) {
            continue;
        }
        pids.push(pid);
        if let Some(children) = children.get(&pid) {
            queue.extend(children.iter().copied());
        }
    }
    pids.into_iter()
        .filter_map(|pid| by_pid.get(&pid).map(|row| row.identity.clone()))
        .collect()
}

/// The agent processes running `session`: its holders' child processes, and the shared server's.
fn agent_root_pids(home: &Path, session: &str) -> Vec<u32> {
    let mut roots = Vec::new();
    let holders = home.join("run/agents/hold");
    if let Ok(entries) = std::fs::read_dir(holders) {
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
            let meta = &record["meta"];
            let mut matches = meta["session"].as_str() == Some(session);
            if !matches
                && let Some(sessions) = meta["sessions"].as_object()
            {
                matches = sessions
                    .values()
                    .any(|note| note["session"].as_str() == Some(session));
            }
            if !matches
                && let Some(sessions) = meta["turns"].as_object()
            {
                matches = sessions
                    .values()
                    .any(|note| note["session"].as_str() == Some(session));
            }
            if !matches
                && let Some(sessions) = meta["backgroundSessions"].as_object()
            {
                matches = sessions.contains_key(session);
            }
            if matches {
                let pid = record["child"]
                    .as_u64()
                    .or_else(|| record["pid"].as_u64())
                    .and_then(|pid| u32::try_from(pid).ok());
                if let Some(pid) = pid {
                    roots.push(pid);
                }
            }
        }
    }
    if let Ok(bytes) = std::fs::read(home.join("run/agents/opencode/server.json"))
        && let Ok(record) = serde_json::from_slice::<Value>(&bytes)
        && let Some(pid) = record["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok())
    {
        roots.push(pid);
    }
    roots.sort_unstable();
    roots.dedup();
    roots
}
