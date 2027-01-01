//! What still runs for a conversation besides its own turn, as the coding agents say it: the
//! commands an agent left running (and those its turn waits on, `foreground`, which end with their
//! tool call), each with what it has printed so far and a way to stop it; and the other tasks an
//! agent keeps going, including its subagents. The agent that started each says when it ends. The resident keeps what's here as its place in
//! `run/work/background/` (`kuvo_store::background`), which the work routes read.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// How long unseen or unending background work can hold a finish (ms).
pub use kuvo_store::background::AT_WORK_LIMIT;

/// The most a command result waits for other commands from the same turn.
pub const COMMAND_WAIT_MS: u64 = 3 * 60 * 1000;

/// How long an ended command's output can still be read.
const KEPT_AFTER: Duration = Duration::from_secs(10 * 60);

/// The order of what this process saw, independent of its wall clock: `[origin, sequence]`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkOrder(pub String, pub u64);

impl WorkOrder {
    pub fn next() -> Self {
        static ORIGIN: OnceLock<String> = OnceLock::new();
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let origin = ORIGIN.get_or_init(|| uuid::Uuid::new_v4().to_string());
        Self(origin.clone(), SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1)
    }
}

pub use kuvo_store::now_ms_u64 as now;

/// A command an agent runs, as the bar lists it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Command {
    pub id: String,
    pub running: bool,
    pub command: String,
    /// What its agent said it's for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The folder it runs in.
    pub cwd: String,
    pub exit: Option<i32>,
    pub session: String,
    pub started: u64,
    pub order: WorkOrder,
    /// Its turn waits on it: it ends with its tool call, never after the turn.
    pub foreground: bool,
}

/// The end of what a command printed, and how much it printed in all (bytes).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Printed {
    pub output: String,
    pub total: u64,
}

/// What it printed from byte `cursor` on, as the engine reads a command's output.
#[derive(Clone, Debug, PartialEq)]
pub struct Read {
    pub output: String,
    pub cursor: u64,
    pub size: u64,
}

/// Where a command's output is read and how it's stopped: its agent's.
pub trait CommandSource: Send + Sync {
    fn output(&self) -> BoxFuture<'_, Printed>;
    fn stop(&self) -> BoxFuture<'_, ()>;
    fn pushes_output(&self) -> bool {
        false
    }
    /// A listener was confirmed in this command's own process tree.
    fn listening(&self) {}
    /// What its agent's own record says of the command's process (nothing, for most).
    fn process(&self) -> BoxFuture<'_, CommandProcess> {
        Box::pin(async { CommandProcess::default() })
    }
}

/// What a command's agent says of its process, from its own record of the step: never guessed
/// from what's running.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandProcess {
    /// The command's own first process, as its agent names it (the shell OpenCode runs it in).
    pub pid: Option<u32>,
    /// When that process started (Unix ms), as its agent says.
    pub started: Option<u64>,
    /// Its agent tells what the command prints while it runs, so no new output means none.
    pub follows_output: bool,
    /// Its agent never started it, and asks nothing about it.
    pub unstarted: bool,
}

/// A subagent or task at work, since when (ms).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Helper {
    pub id: String,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<WorkOrder>,
}

/// A command as the work file keeps it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Running {
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
    pub command: String,
    /// What its agent said it's for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub started: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<WorkOrder>,
}

/// What runs for a session besides its own turn.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Work {
    #[serde(default)]
    pub commands: Vec<Running>,
    #[serde(default)]
    pub subagents: Vec<Helper>,
    /// What else its agent keeps going.
    #[serde(default)]
    pub tasks: Vec<Helper>,
}

impl Work {
    fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.subagents.is_empty() && self.tasks.is_empty()
    }
}

struct Kept {
    job: Command,
    ports: Vec<u16>,
    source: Arc<dyn CommandSource>,
    ended: Option<Instant>,
}

#[derive(Default)]
struct State {
    commands: HashMap<String, Kept>,
    /// Between observing the exit and admitting its result. Several may finish together.
    delivering: HashMap<String, (String, u64)>,
    /// Automatic command results still in the conversation's inbox.
    queued: HashMap<String, u64>,
    /// Each session's tasks, by the agent thread that keeps them.
    tasks: HashMap<String, SessionTasks>,
    children: HashMap<String, ChildWork>,
    /// Each session's steps whose command its agent never started.
    unstarted: HashMap<String, HashSet<String>>,
}

/// Finished tasks whose results still need delivery keep their holder and conversation
/// alive. They aren't running processes to name in a report.
#[derive(PartialEq)]
struct SessionTasks {
    live: Vec<Helper>,
    pending: Vec<Helper>,
    routed: Vec<Helper>,
    command_until: Option<u64>,
    waits: bool,
}

/// An exit on its way to the inbox. Dropping it after admission hands the
/// wait over to the queue. Cancellation also releases it.
pub struct CommandDelivery {
    background: Background,
    id: String,
}

impl Drop for CommandDelivery {
    fn drop(&mut self) {
        self.background.change(|state| state.delivering.remove(&self.id));
    }
}

struct ChildWork {
    parent: String,
    ending: bool,
    // Owned by the child writer. Its policy can refer back to this registry.
    permissions: std::sync::Weak<OnceLock<Arc<crate::turn_sink::AskPort>>>,
    helper: Helper,
    background: bool,
    cancel: tokio_util::sync::CancellationToken,
}

/// A subagent at work under its parent, listed until this is dropped.
pub struct ChildActivity {
    owner: Background,
    pub(crate) permissions: Arc<OnceLock<Arc<crate::turn_sink::AskPort>>>,
    id: String,
    order: WorkOrder,
    cancel: tokio_util::sync::CancellationToken,
}

impl ChildActivity {
    pub(crate) fn ending(&self) {
        self.owner.change(|state| {
            if let Some(child) = state.children.get_mut(&self.id)
                && child.helper.order.as_ref() == Some(&self.order)
            {
                child.ending = true;
            }
        });
    }

    pub fn cancelled(&self) -> tokio_util::sync::CancellationToken {
        self.cancel.clone()
    }
}

impl Drop for ChildActivity {
    fn drop(&mut self) {
        self.owner.change(|state| {
            if state
                .children
                .get(&self.id)
                .is_some_and(|child| child.helper.order.as_ref() == Some(&self.order))
            {
                state.children.remove(&self.id);
            }
        });
    }
}

/// The commands and tasks the agents here have going: one for the resident, shared with each
/// conversation's thread.
#[derive(Clone)]
pub struct Background {
    state: Arc<Mutex<State>>,
    changed: Arc<watch::Sender<u64>>,
    output_changed: Arc<watch::Sender<u64>>,
}

impl Default for Background {
    fn default() -> Self {
        Self {
            state: Arc::default(),
            changed: Arc::new(watch::channel(0).0),
            output_changed: Arc::new(watch::channel(0).0),
        }
    }
}

impl Background {
    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        // (An ended one's output stays readable a while.)
        state
            .commands
            .retain(|_, kept| kept.ended.is_none_or(|at| at.elapsed() < KEPT_AFTER));
        let result = change(&mut state);
        drop(state);
        self.changed.send_modify(|count| *count += 1);
        result
    }

    fn read<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.state.lock().unwrap_or_else(|error| error.into_inner()))
    }

    /// Told each time something here changes.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn output_changes(&self) -> watch::Receiver<u64> {
        self.output_changed.subscribe()
    }
    pub(crate) fn note_output(&self) {
        self.output_changed
            .send_modify(|count| *count = count.wrapping_add(1));
    }
    pub fn output_is_pushed(&self, id: &str) -> bool {
        self.read(|state| {
            state
                .commands
                .get(id)
                .is_some_and(|kept| kept.source.pushes_output())
        })
    }

    /// A command an agent left running (or, `foreground`, one its turn waits on): its id here.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &self,
        session: &str,
        cwd: &str,
        command: &str,
        source: Arc<dyn CommandSource>,
        started: u64,
        order: WorkOrder,
        foreground: bool,
    ) -> String {
        let id = Self::new_id();
        self.restore(
            Command {
                id: id.clone(),
                running: true,
                command: command.to_owned(),
                title: None,
                cwd: cwd.to_owned(),
                exit: None,
                session: session.to_owned(),
                started,
                order,
                foreground,
            },
            source,
        );
        id
    }

    /// The id a command gets here where it has none of its own.
    pub(crate) fn new_id() -> String {
        format!("shl_{}", uuid::Uuid::new_v4().simple())
    }

    /// List a running command as it is: one with an id or a title of its own, or one whose agent
    /// was adopted again (it keeps its public id).
    pub fn restore(&self, job: Command, source: Arc<dyn CommandSource>) {
        self.change(|state| {
            state.commands.insert(
                job.id.clone(),
                Kept {
                    job,
                    ports: Vec::new(),
                    source,
                    ended: None,
                },
            )
        });
    }

    /// The first confirmed listener settles the classification for this
    /// invocation, including after its socket closes on the way to exit.
    pub fn listening(&self, job: &Command, ports: Vec<u16>) {
        if ports.is_empty() { return; }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(kept) = state.commands.get_mut(&job.id) else { return };
        if !kept.job.running || kept.job.order != job.order || !kept.ports.is_empty() { return; }
        kept.source.listening();
        kept.ports = ports;
        drop(state);
        self.changed.send_modify(|count| *count += 1);
    }

    pub(crate) fn ports(&self, id: &str) -> Vec<u16> {
        self.read(|state| state.commands.get(id).map(|kept| kept.ports.clone()).unwrap_or_default())
    }

    pub fn service(&self, id: &str) -> bool {
        self.read(|state| state.commands.get(id).is_some_and(|kept| !kept.ports.is_empty()))
    }

    pub fn delivering(&self, id: &str) -> Option<CommandDelivery> {
        let job = self.command(id)?;
        if job.foreground || self.service(id) {
            return None;
        }
        Some(self.delivering_result(id, &job.session))
    }

    /// A result waiting for admission, including after a resident restart.
    pub fn delivering_result(&self, id: &str, session: &str) -> CommandDelivery {
        self.change(|state| state.delivering.insert(id.to_owned(), (session.to_owned(), now().saturating_add(AT_WORK_LIMIT))));
        CommandDelivery { background: self.clone(), id: id.to_owned() }
    }

    pub(crate) fn command_queued(&self, session: &str, waiting: bool) {
        if self.read(|state| state.queued.contains_key(session)) == waiting {
            return;
        }
        self.change(|state| {
            let at = now();
            state.queued.retain(|_, until| *until > at);
            if waiting {
                state.queued.insert(session.to_owned(), at.saturating_add(AT_WORK_LIMIT));
            } else {
                state.queued.remove(session);
            }
        });
    }

    /// A session can be waiting without running a turn or even a process.
    /// The deadline is for a single expiry timer, never a check on the process.
    pub fn command_waits(&self, at: u64) -> BTreeMap<String, u64> {
        self.read(|state| {
            let mut waits = BTreeMap::<String, u64>::new();
            let mut hold = |session: &str, until: u64| {
                if until > at {
                    let end = waits.entry(session.to_owned()).or_default();
                    *end = (*end).max(until);
                }
            };
            for kept in state.commands.values() {
                let job = &kept.job;
                if job.running && !job.foreground && kept.ports.is_empty() {
                    hold(&job.session, job.started.saturating_add(AT_WORK_LIMIT));
                }
            }
            for (session, until) in state.delivering.values() {
                hold(session, *until);
            }
            for (session, until) in &state.queued {
                hold(session, *until);
            }
            for (session, tasks) in &state.tasks {
                if let Some(until) = tasks.command_until {
                    hold(session, until);
                }
            }
            waits
        })
    }

    /// It ended (or its agent did): the bar lets it go.
    pub fn end(&self, id: &str, exit: Option<i32>) {
        self.change(|state| {
            if let Some(kept) = state.commands.get_mut(id)
                && kept.job.running
            {
                kept.job.running = false;
                kept.job.exit = exit.or(kept.job.exit);
                kept.ended = Some(Instant::now());
            }
        });
    }

    pub fn command(&self, id: &str) -> Option<Command> {
        self.read(|state| state.commands.get(id).map(|kept| kept.job.clone()))
    }

    /// Every command known, running or lately ended.
    pub fn commands(&self) -> Vec<Command> {
        self.read(|state| {
            let mut all: Vec<_> = state
                .commands
                .values()
                .map(|kept| kept.job.clone())
                .collect();
            all.sort_by_key(|job| job.started);
            all
        })
    }

    /// Just the count, without copying the contents of every command.
    pub(crate) fn command_count(&self, session: &str) -> usize {
        self.read(|state| state.commands.values().filter(|kept| {
            kept.job.running && !kept.job.foreground && kept.job.session == session
        }).count())
    }

    /// A session's commands running now that it left running (with `foreground`, its turn's too).
    pub fn running(&self, session: &str, foreground: bool) -> Vec<Command> {
        self.commands()
            .into_iter()
            .filter(|job| job.running && job.session == session && (foreground || !job.foreground))
            .collect()
    }

    /// What it printed so far: its stored end and how many bytes it printed in all.
    pub async fn printed(&self, id: &str) -> Option<Printed> {
        let source = self.read(|state| state.commands.get(id).map(|kept| kept.source.clone()))?;
        Some(source.output().await)
    }

    /// The steps of `session` whose command its agent never started, with nothing asked about
    /// them, as it last said.
    pub fn set_unstarted(&self, session: &str, calls: HashSet<String>) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if calls.is_empty() {
            state.unstarted.remove(session);
        } else {
            state.unstarted.insert(session.to_owned(), calls);
        }
    }

    pub(crate) fn is_unstarted(&self, session: &str, call: &str) -> bool {
        self.read(|state| state.unstarted.get(session).is_some_and(|calls| calls.contains(call)))
    }

    /// What its agent says of the command's process.
    pub async fn process(&self, id: &str) -> Option<CommandProcess> {
        let source = self.read(|state| state.commands.get(id).map(|kept| kept.source.clone()))?;
        Some(source.process().await)
    }

    /// What it printed from byte `cursor` on, `limit` bytes at most. Only its end is known: what's
    /// asked from before that comes from where it begins.
    pub async fn output(&self, id: &str, cursor: u64, limit: Option<u64>) -> Option<Read> {
        let source = self.read(|state| state.commands.get(id).map(|kept| kept.source.clone()))?;
        let printed = source.output().await;
        let bytes = printed.output.as_bytes();
        let total = printed.total.max(bytes.len() as u64);
        let known = total - bytes.len() as u64;
        let start = cursor.max(known);
        let end = limit.map_or(total, |limit| total.min(cursor + limit));
        let output = if start < end {
            String::from_utf8_lossy(&bytes[(start - known) as usize..(end - known) as usize])
                .into_owned()
        } else {
            String::new()
        };
        Some(Read {
            output,
            cursor: start.max(end),
            size: total,
        })
    }

    /// Stop it, if it still runs. False for one not known here.
    pub async fn stop(&self, id: &str) -> bool {
        self.stop_command(id, false).await
    }

    pub(crate) async fn stop_running(&self, id: &str) -> bool {
        self.stop_command(id, true).await
    }

    async fn stop_command(&self, id: &str, only_running: bool) -> bool {
        let Some((source, running)) = self.read(|state| {
            state
                .commands
                .get(id)
                .map(|kept| (kept.source.clone(), kept.job.running))
        }) else {
            return false;
        };
        if running {
            source.stop().await;
        }
        running || !only_running
    }

    /// Lists subagent `id` at work under `parent` while the returned activity lives.
    pub fn begin_child(&self, parent: &str, id: &str, background: bool) -> ChildActivity {
        let cancel = tokio_util::sync::CancellationToken::new();
        let permissions = Arc::new(OnceLock::new());
        let order = WorkOrder::next();
        self.change(|state| {
            if let Some(old) = state.children.insert(
                id.into(),
                ChildWork {
                    parent: parent.into(),
                    ending: false,
                    permissions: Arc::downgrade(&permissions),
                    helper: Helper {
                        id: id.into(),
                        since: now(),
                        order: Some(order.clone()),
                    },
                    background,
                    cancel: cancel.clone(),
                },
            ) {
                old.cancel.cancel();
            }
        });
        ChildActivity {
            owner: self.clone(),
            permissions,
            id: id.into(),
            order,
            cancel,
        }
    }

    pub(crate) fn child_ids(&self) -> std::collections::BTreeSet<String> {
        self.read(|state| state.children.keys().cloned().collect())
    }

    /// A background child can still be at work after its parent turn ended.
    pub(crate) fn child_asks(&self, parent: &str, id: &str) -> Option<Arc<dyn crate::session::AskSink>> {
        self.read(|state| {
            let child = state.children.get(id)?;
            if child.parent != parent || !child.background || child.cancel.is_cancelled() {
                return None;
            }
            Some(child.permissions.upgrade()?.get()?.clone() as Arc<dyn crate::session::AskSink>)
        })
    }

    pub(crate) fn set_child_background(&self, id: &str, background: bool) {
        self.change(|state| {
            if let Some(child) = state.children.get_mut(id) {
                child.background = background;
            }
        });
    }

    /// The session running this subagent, for the lifetime of its child activity.
    pub fn child_parent(&self, id: &str) -> Option<String> {
        self.read(|state| state.children.get(id).map(|child| child.parent.clone()))
    }

    /// The sessions with a subagent at work now.
    pub fn child_parents(&self) -> BTreeSet<String> {
        self.read(|state| {
            state
                .children
                .values()
                .map(|child| child.parent.clone())
                .collect()
        })
    }

    pub(crate) fn children_of(&self, parent: &str) -> BTreeSet<String> {
        self.read(|state| {
            state
                .children
                .iter()
                .filter(|(_, child)| child.parent == parent)
                .map(|(id, _)| id.clone())
                .collect()
        })
    }

    /// How many subagents work for `session` now: those with a conversation here, or else those
    /// only its agent knows.
    pub(crate) fn subagents_of(&self, session: &str) -> usize {
        match self.children_of(session).len() {
            0 => self.read(|state| state.tasks.get(session).map_or(0, |tasks| tasks.live.len())),
            children => children,
        }
    }

    pub(crate) fn has_helpers(&self, session: &str) -> bool {
        self.read(|state| state.tasks.contains_key(session))
    }

    /// Whether `id` is a subagent at work now (its activity reaches its parent, not the session's
    /// own events).
    pub fn has_child(&self, id: &str) -> bool {
        self.read(|state| state.children.contains_key(id))
    }

    /// A subsequent call in the same child conversation must not replace
    /// a writer that is still committing its end.
    pub(crate) async fn child_end_saved(&self, id: &str) {
        let mut changes = self.changes();
        while self.read(|state| state.children.get(id).is_some_and(|child| child.ending)) {
            if changes.changed().await.is_err() {
                break;
            }
        }
    }

    pub(crate) fn stop_child(&self, id: &str) -> bool {
        self.read(|state| {
            state
                .children
                .get(id)
                .map(|child| child.cancel.cancel())
                .is_some()
        })
    }

    /// Work that must survive a conversation letting go of its agent.
    pub(crate) fn keeps_working(&self, session: &str) -> bool {
        self.read(|state| {
            state
                .commands
                .values()
                .any(|kept| kept.job.session == session && kept.job.running)
                || state.children.values().any(|child| child.parent == session)
                || state.tasks.contains_key(session)
        })
    }

    pub(crate) fn completion_pending(&self, session: &str) -> bool {
        self.read(|state| state.tasks.get(session).is_some_and(|tasks| !tasks.pending.is_empty()))
    }

    pub(crate) fn completion_routed(&self, session: &str) -> bool {
        self.read(|state| state.tasks.get(session).is_some_and(|tasks| !tasks.routed.is_empty()))
    }

    /// Whether a starter still needs to wait for the result of something
    /// that ended. Service notifications still go to their owner.
    pub fn completion_waits(&self, session: &str) -> bool {
        self.read(|state| {
            let at = now();
            state.tasks.get(session).is_some_and(|tasks| tasks.waits)
                || state.queued.get(session).is_some_and(|until| *until > at)
                || state.delivering.values().any(|(id, until)| id == session && *until > at)
        })
    }

    pub fn set_tasks(&self, session: &str, tasks: Vec<Helper>) {
        self.set_tasks_with_completions(session, tasks, Vec::new(), Vec::new(), None, false);
    }

    pub(crate) fn set_tasks_with_completions(
        &self,
        session: &str,
        live: Vec<Helper>,
        pending: Vec<Helper>,
        routed: Vec<Helper>,
        command_until: Option<u64>,
        waits: bool,
    ) {
        self.keep_tasks(session, SessionTasks { live, pending, routed, command_until, waits });
    }

    fn keep_tasks(&self, session: &str, tasks: SessionTasks) {
        let empty = tasks.live.is_empty() && tasks.pending.is_empty() && tasks.routed.is_empty();
        let tasks = (!empty).then_some(tasks);
        if self.read(|state| state.tasks.get(session) == tasks.as_ref()) {
            return;
        }
        self.change(|state| match tasks {
            Some(tasks) => { state.tasks.insert(session.to_owned(), tasks); }
            None => { state.tasks.remove(session); }
        });
    }

    /// A lead can stop only work still in progress, not a result awaiting delivery.
    pub fn left_running(&self, session: &str) -> Option<Work> {
        self.all_left_running().remove(session)
    }

    /// As `left_running`, for every session that left something.
    pub fn all_left_running(&self) -> BTreeMap<String, Work> {
        self.collect_work(false, |tasks| tasks.live.clone())
    }

    /// What still runs for each session besides its own turn: commands it left running and other
    /// tasks its agent keeps going. With `foreground` (what clients list), the commands its turn
    /// waits on too.
    pub fn work(&self, foreground: bool) -> BTreeMap<String, Work> {
        self.collect_work(foreground, |tasks| {
            let mut held = tasks.live.clone();
            if !tasks.pending.is_empty() || !tasks.routed.is_empty() {
                held.extend(tasks.pending.iter().chain(&tasks.routed).cloned());
                held.sort_by(|a, b| a.since.cmp(&b.since).then_with(|| a.id.cmp(&b.id)));
                held.dedup_by(|a, b| a.id == b.id);
            }
            held
        })
    }

    fn collect_work(
        &self,
        foreground: bool,
        helpers: impl Fn(&SessionTasks) -> Vec<Helper>,
    ) -> BTreeMap<String, Work> {
        let mut all: BTreeMap<String, Work> = BTreeMap::new();
        self.read(|state| {
            let mut jobs: Vec<_> = state.commands.values()
                .filter(|kept| kept.job.running && (foreground || !kept.job.foreground))
                .collect();
            jobs.sort_by_key(|kept| kept.job.started);
            for kept in jobs {
                let job = &kept.job;
                all.entry(job.session.clone()).or_default().commands.push(Running {
                    id: job.id.clone(),
                    command: job.command.clone(),
                    title: job.title.clone(),
                    ports: kept.ports.clone(),
                    started: job.started,
                    order: Some(job.order.clone()),
                });
            }
            for child in state.children.values().filter(|child| child.background) {
                all.entry(child.parent.clone())
                    .or_default()
                    .subagents
                    .push(child.helper.clone());
            }
            for (session, tasks) in &state.tasks {
                let work = all.entry(session.clone()).or_default();
                work.tasks = helpers(tasks);
            }
        });
        all.retain(|_, work| !work.is_empty());
        all
    }
}

impl Background {
    /// Keep `folder` (`kuvo_store::background`) saying what runs here, as its `bridge` place, what
    /// clients list (commands its turns wait on too): now, and as it changes, each session's by
    /// itself. Other places there stay as they are.
    pub fn publish(&self, folder: PathBuf) -> tokio::task::JoinHandle<()> {
        let background = self.clone();
        let mut changes = self.changes();
        tokio::spawn(async move {
            let mut written = None;
            loop {
                let work = background.work(true);
                let mut again = false;
                if written.as_ref() != Some(&work) {
                    let folder = folder.clone();
                    let saved = tokio::task::spawn_blocking(move || {
                        let saved = save(&folder, written.as_ref(), &work);
                        (saved, written, work)
                    });
                    match saved.await {
                        Ok((Ok(()), _, work)) => written = Some(work),
                        Ok((Err(error), before, _)) => {
                            written = before;
                            again = true;
                            eprintln!("Kuvo could not say what its agents keep going: {error}")
                        }
                        Err(_) => return,
                    }
                }
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return },
                    () = tokio::time::sleep(SAID_AGAIN), if again => {}
                }
            }
        })
    }
}

/// How long until what couldn't be saved is tried again, where nothing changes sooner.
const SAID_AGAIN: Duration = Duration::from_secs(5);

/// The place in the folder that's the coding agents'.
const PLACE: &str = "bridge";

/// Writes each session whose `work` isn't as `before`, and removes those nothing runs for any more;
/// at the start (no `before`), whatever a Kuvo that crashed left. (Only `publish` calls it, one at
/// a time.)
fn save(folder: &Path, before: Option<&BTreeMap<String, Work>>, work: &BTreeMap<String, Work>) -> io::Result<()> {
    let ended: Vec<String> = match before {
        Some(before) => before.keys().filter(|session| !work.contains_key(*session)).cloned().collect(),
        None => match fs::read_dir(folder) {
            Ok(entries) => entries.filter_map(|entry| {
                let name = entry.ok()?.file_name();
                let (place, session) = kuvo_store::background::named(name.to_str()?)?;
                (place == PLACE && !work.contains_key(session)).then(|| session.to_owned())
            }).collect(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        },
    };
    let file = |session: &str| folder.join(format!("{PLACE}.{session}.json"));
    for session in ended {
        match fs::remove_file(file(&session)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    for (session, work) in work {
        if before.and_then(|before| before.get(session)) == Some(work) {
            continue;
        }
        fs::create_dir_all(folder)?;
        // (True only while this computer is up: a power cut ends what runs, and it's said anew at the start.)
        kuvo_store::files::write_atomic_unflushed(&file(session), &serde_json::to_vec(work)?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Printing(&'static str, u64);

    impl CommandSource for Printing {
        fn output(&self) -> BoxFuture<'_, Printed> {
            Box::pin(async move {
                Printed {
                    output: self.0.to_owned(),
                    total: self.1,
                }
            })
        }
        fn stop(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    #[tokio::test(start_paused = true)]
    async fn what_runs_is_saved_later_where_it_couldnt_be() {
        let run = tempfile::tempdir().unwrap();
        let folder = run.path().join(kuvo_store::background::FOLDER);
        // (A folder that can't be made yet.)
        std::fs::write(run.path().join("work"), "").unwrap();
        let background = Background::default();
        background.add("ses_a", "/work", "npm run dev", Arc::new(Printing("", 0)), 10, WorkOrder::next(), false);
        let _saying = background.publish(folder.clone());
        tokio::time::sleep(SAID_AGAIN / 2).await;
        std::fs::remove_file(run.path().join("work")).unwrap();
        tokio::time::sleep(SAID_AGAIN * 2).await;
        assert!(std::fs::read_to_string(folder.join("bridge.ses_a.json")).unwrap().contains("npm run dev"));
    }

    /// What runs for one session changing writes that session's file and no other's; it's gone
    /// with the last of its work, and so is what a Kuvo that crashed left.
    #[test]
    fn a_session_at_work_has_a_file_of_its_own_while_something_runs() {
        let run = tempfile::tempdir().unwrap();
        let folder = run.path().join(kuvo_store::background::FOLDER);
        let work = |sessions: &[(&str, &str)]| sessions.iter().map(|(session, command)| {
            let command = Running { command: (*command).to_owned(), ..serde_json::from_value(serde_json::json!({"id": "cmd", "command": "", "started": 1})).unwrap() };
            ((*session).to_owned(), Work { commands: vec![command], ..Work::default() })
        }).collect::<BTreeMap<_, _>>();
        let names = || {
            let mut names: Vec<_> = fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        };
        save(&folder, None, &BTreeMap::new()).unwrap();
        assert!(!folder.exists());

        fs::create_dir_all(&folder).unwrap();
        for left in ["bridge.ses_old.json", "bridge.ses_a.json", "other.ses_old.json"] {
            fs::write(folder.join(left), "{}").unwrap();
        }
        let first = work(&[("ses_a", "make"), ("ses_b", "npm run dev")]);
        save(&folder, None, &first).unwrap();
        assert_eq!(names(), ["bridge.ses_a.json", "bridge.ses_b.json", "other.ses_old.json"]);

        fs::write(folder.join("bridge.ses_b.json"), "not written again").unwrap();
        let second = work(&[("ses_a", "make test"), ("ses_b", "npm run dev")]);
        save(&folder, Some(&first), &second).unwrap();
        assert!(fs::read_to_string(folder.join("bridge.ses_a.json")).unwrap().contains("make test"));
        assert_eq!(fs::read_to_string(folder.join("bridge.ses_b.json")).unwrap(), "not written again");

        save(&folder, Some(&second), &work(&[("ses_b", "npm run dev")])).unwrap();
        assert_eq!(names(), ["bridge.ses_b.json", "other.ses_old.json"]);
    }

    #[test]
    fn a_command_hands_its_wait_to_the_inbox_without_counting_a_service_or_foreground_step() {
        let jobs = Background::default();
        let add = |command, foreground| jobs.add("ses_a", "/work", command, Arc::new(Printing("", 0)), 10, WorkOrder::next(), foreground);
        for command in ["cd web && npm run dev", "npm --prefix web run dev", "make dev"] {
            let id = add(command, false);
            let job = jobs.command(&id).unwrap();
            assert!(jobs.command_waits(12).contains_key("ses_a"));
            jobs.listening(&job, vec![5173]);
            assert_eq!(jobs.left_running("ses_a").unwrap().commands.iter()
                .find(|row| row.id == id).unwrap().ports, [5173]);
            assert!(jobs.delivering(&id).is_none());
        }
        add("test", true);
        assert!(jobs.command_waits(12).is_empty());
        let build = add("npm start", false);
        let test = add("npm test", false);
        assert!(jobs.command_waits(10 + AT_WORK_LIMIT).is_empty());
        jobs.end(&build, None);
        assert_eq!(jobs.command_waits(12)["ses_a"], 10 + AT_WORK_LIMIT);
        let delivery = jobs.delivering(&test).unwrap();
        jobs.end(&test, Some(0));
        assert!(jobs.command_waits(12).contains_key("ses_a"));
        jobs.command_queued("ses_a", true);
        drop(delivery);
        assert!(jobs.command_waits(now()).contains_key("ses_a"));
        jobs.command_queued("ses_a", false);
        assert!(jobs.command_waits(now()).is_empty());
    }

    #[tokio::test]
    async fn a_command_left_running_is_listed_read_and_let_go() {
        let background = Background::default();
        let mut changes = background.changes();
        let id = background.add(
            "ses_a",
            "/work",
            "npm run dev",
            Arc::new(Printing("ready on :3000\n", 115)),
            10,
            WorkOrder::next(),
            false,
        );
        let waited = background.add(
            "ses_a",
            "/work",
            "npm test",
            Arc::new(Printing("", 0)),
            20,
            WorkOrder::next(),
            true,
        );
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();
        // What its turn waits on isn't left running; clients list it.
        assert_eq!(background.command_count("ses_a"), 1);
        assert_eq!(background.command_count("ses_b"), 0);
        assert_eq!(background.work(false)["ses_a"].commands.len(), 1);
        assert_eq!(background.work(true)["ses_a"].commands.len(), 2);
        // Only the end of what it printed is known: what's asked from before comes from there.
        let read = background.output(&id, 0, Some(24_000)).await.unwrap();
        assert_eq!(
            (read.output.as_str(), read.cursor, read.size),
            ("ready on :3000\n", 115, 115)
        );
        let tail = background.output(&id, 110, None).await.unwrap();
        assert_eq!(tail.output, "3000\n");
        background.end(&id, Some(0));
        assert_eq!(background.command_count("ses_a"), 0);
        background.end(&waited, None);
        assert!(changes.has_changed().unwrap());
        assert!(background.work(true).is_empty());
        assert_eq!(background.command(&id).unwrap().exit, Some(0));
        assert!(background.output(&id, 0, None).await.is_some());
        background.set_tasks(
            "ses_b",
            vec![Helper {
                id: "t1".into(),
                since: 5,
                order: None,
            }],
        );
        assert_eq!(background.work(false)["ses_b"].tasks.len(), 1);
        background.set_tasks("ses_b", Vec::new());
        assert!(background.work(false).is_empty());
    }
}
