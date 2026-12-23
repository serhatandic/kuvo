//! What still runs for a conversation besides its own turn, as the coding agents say it: the
//! commands an agent left running (and those its turn waits on, `foreground`, which end with their
//! tool call), each with what it has printed so far and a way to stop it; and the other tasks an
//! agent keeps going, including its subagents. The agent that started each says when it ends. The resident publishes what's here as its place in
//! `run/work/background.json`, which the work routes read.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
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
    /// Those of `tasks` listed among its processes, each by the id its row has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub processes: Vec<Running>,
}

/// A task an agent keeps going and names itself, listed among its session's processes.
#[derive(Clone, PartialEq)]
pub(crate) struct AgentTask {
    /// Its id is the agent's own: another session's task may have the same.
    pub helper: Helper,
    pub command: String,
}

/// The id a task's row has: its session's and its agent's, so no two sessions share one, and the
/// same after a restart.
fn agent_task_id(session: &str, task: &str) -> String {
    format!("task:{session}:{task}")
}

impl Work {
    fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.subagents.is_empty() && self.tasks.is_empty()
    }
}

struct Kept {
    job: Command,
    source: Arc<dyn CommandSource>,
    ended: Option<Instant>,
}

#[derive(Default)]
struct State {
    commands: HashMap<String, Kept>,
    /// Each session's tasks, by the agent thread that keeps them.
    tasks: HashMap<String, SessionTasks>,
    children: HashMap<String, ChildWork>,
}

/// Finished tasks whose results still need delivery keep their holder and conversation
/// alive. They aren't running processes to name in a report.
#[derive(PartialEq)]
struct SessionTasks {
    live: Vec<Helper>,
    pending: Vec<Helper>,
    routed: Vec<Helper>,
    /// Those of `live` listed as processes.
    listed: Vec<AgentTask>,
}

struct ChildWork {
    parent: String,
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
                    source,
                    ended: None,
                },
            )
        });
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

    /// Whether `id` is a task its agent still keeps going. It's listed only: a file its agent
    /// says it prints to is just a path, not shown to be the task's, so it's never opened; and
    /// no request is confirmed to end one task (`session/cancel` ends the whole turn).
    pub fn is_agent_task(&self, id: &str) -> bool {
        self.read(|state| {
            state.tasks.iter().any(|(session, tasks)| {
                tasks.listed.iter().any(|task| agent_task_id(session, &task.helper.id) == id)
            })
        })
    }

    /// Stop it, if it still runs. False for one not known here.
    pub async fn stop(&self, id: &str) -> bool {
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
        true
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

    pub(crate) fn has_helpers(&self, session: &str) -> bool {
        self.read(|state| state.tasks.contains_key(session))
    }

    /// Whether `id` is a subagent at work now (its activity reaches its parent, not the session's
    /// own events).
    pub fn has_child(&self, id: &str) -> bool {
        self.read(|state| state.children.contains_key(id))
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

    /// Whether a task that ended is still to reach the conversation, in a turn of its agent's own.
    pub fn completion_waits(&self, session: &str) -> bool {
        self.completion_pending(session) || self.completion_routed(session)
    }

    pub fn set_tasks(&self, session: &str, tasks: Vec<Helper>) {
        self.set_tasks_with_completions(session, tasks, Vec::new(), Vec::new());
    }

    pub(crate) fn set_tasks_with_completions(
        &self,
        session: &str,
        live: Vec<Helper>,
        pending: Vec<Helper>,
        routed: Vec<Helper>,
    ) {
        self.keep_tasks(session, SessionTasks { live, pending, routed, listed: Vec::new() });
    }

    /// The tasks an agent names itself, whole at each change: at work, and among the processes.
    pub(crate) fn set_agent_tasks(&self, session: &str, listed: Vec<AgentTask>) {
        let live = listed.iter().map(|task| task.helper.clone()).collect();
        self.keep_tasks(session, SessionTasks { live, pending: Vec::new(), routed: Vec::new(), listed });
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
        self.collect_work(false, |tasks| tasks.live.clone()).remove(session)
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
        for job in self.commands() {
            if job.running && (foreground || !job.foreground) {
                all.entry(job.session.clone())
                    .or_default()
                    .commands
                    .push(Running {
                        id: job.id,
                        command: job.command,
                        title: job.title,
                        started: job.started,
                        order: Some(job.order),
                    });
            }
        }
        self.read(|state| {
            for child in state.children.values().filter(|child| child.background) {
                all.entry(child.parent.clone())
                    .or_default()
                    .subagents
                    .push(child.helper.clone());
            }
            for (session, tasks) in &state.tasks {
                let work = all.entry(session.clone()).or_default();
                work.tasks = helpers(tasks);
                work.processes = tasks
                    .listed
                    .iter()
                    .map(|task| Running {
                        id: agent_task_id(session, &task.helper.id),
                        command: task.command.clone(),
                        title: None,
                        started: task.helper.since,
                        order: task.helper.order.clone(),
                    })
                    .collect();
            }
        });
        all.retain(|_, work| !work.is_empty());
        all
    }
}

impl Background {
    /// Keep `file` (`run/work/background.json`) saying what runs here, as its `bridge` place,
    /// what clients list (commands its turns wait on too): now, and as it changes. Other places
    /// there stay as they are.
    pub fn publish(&self, file: std::path::PathBuf) -> tokio::task::JoinHandle<()> {
        let background = self.clone();
        let mut changes = self.changes();
        tokio::spawn(async move {
            let mut written = None;
            loop {
                let work = background.work(true);
                if written.as_ref() != Some(&work) {
                    let place = serde_json::json!({ "sessions": &work, "folders": [] });
                    let file = file.clone();
                    let saved =
                        tokio::task::spawn_blocking(move || write_place(&file, "bridge", place))
                            .await;
                    match saved {
                        Ok(Ok(())) => written = Some(work),
                        Ok(Err(error)) => {
                            eprintln!("Kuvo could not say what its agents keep going: {error}")
                        }
                        Err(_) => return,
                    }
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

/// `place`'s part of the work file, the others' as they are.
fn write_place(
    file: &std::path::Path,
    from: &str,
    place: serde_json::Value,
) -> std::io::Result<()> {
    // (Under the file's lock, as the engine's place is written beside it.)
    // Do not create the work directory or a lock for an empty pristine place.
    let empty = place["sessions"]
        .as_object()
        .is_some_and(|rows| rows.is_empty())
        && place["folders"]
            .as_array()
            .is_some_and(|rows| rows.is_empty());
    if empty && !file.exists() {
        return Ok(());
    }
    let lock = file.with_file_name(".background.lock");
    let (stale, wait) = (
        std::time::Duration::from_secs(10),
        std::time::Duration::from_secs(3),
    );
    let _lock = kuvo_store::locks::StaleLock::acquire(
        &lock,
        stale,
        wait,
        kuvo_store::locks::OnBusy::Proceed,
    );
    let mut all = std::fs::read(file)
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes).ok()
        })
        .unwrap_or_default();
    if all.get(from) == Some(&place) || empty && !all.contains_key(from) {
        return Ok(());
    }
    all.insert(from.to_owned(), place);
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    kuvo_store::files::write_atomic(file, &serde_json::to_vec(&all)?)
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

    /// Two sessions' agents can name their tasks alike: each is its own session's process, and one
    /// ending (or a command stopped) leaves the others.
    #[tokio::test]
    async fn an_agents_tasks_are_its_own_sessions_processes() {
        let task = |id: &str, command: &str| AgentTask {
            helper: Helper { id: id.into(), since: 5, order: None },
            command: command.into(),
        };
        let background = Background::default();
        let shell = background.add("ses_a", "/work", "make", Arc::new(Printing("", 0)), 1, WorkOrder::next(), false);
        background.set_agent_tasks("ses_a", vec![task("bg1", "npm run dev"), task("bg2", "npm test")]);
        background.set_agent_tasks("ses_b", vec![task("bg1", "cargo watch")]);

        let listed = |session: &str| -> Vec<(String, String)> {
            let work = background.work(true).remove(session).unwrap_or_default();
            work.processes.into_iter().map(|row| (row.id, row.command)).collect()
        };
        let (a, b) = (listed("ses_a"), listed("ses_b"));
        assert_eq!(a.iter().map(|row| row.1.as_str()).collect::<Vec<_>>(), ["npm run dev", "npm test"]);
        assert_eq!(b.iter().map(|row| row.1.as_str()).collect::<Vec<_>>(), ["cargo watch"]);
        assert_ne!(a[0].0, b[0].0);
        // Counted once, as tasks; the command it left running stays a command.
        let work = background.work(true);
        assert_eq!((work["ses_a"].commands.len(), work["ses_a"].tasks.len()), (1, 2));

        // What a task prints isn't known here; the command's still is.
        assert!(background.output(&a[0].0, 0, None).await.is_none());
        assert!(background.output(&shell, 0, None).await.is_some());

        // One ends: its sibling, the other session's of the same name and the command go on.
        background.set_agent_tasks("ses_a", vec![task("bg2", "npm test")]);
        assert!(!background.is_agent_task(&a[0].0));
        assert!(background.is_agent_task(&a[1].0) && background.is_agent_task(&b[0].0));
        assert!(background.command(&shell).unwrap().running);
        // Its agent let go of: none of its tasks stay listed.
        background.set_tasks("ses_a", Vec::new());
        assert!(listed("ses_a").is_empty());
        assert_eq!(listed("ses_b"), b);
    }
}
