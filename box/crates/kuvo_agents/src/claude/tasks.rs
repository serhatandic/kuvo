//! Claude Code's background tasks, as the bar shows them: a command it left running (or moved to
//! the background) goes in the conversation's commands while it runs, with what it printed and a
//! way to stop it; what else it keeps going is a task. Each ends as Claude Code says it did, or with
//! Claude Code itself.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    sync::{Arc, Mutex},
};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::background::{Background, CommandSource, Helper, Printed, WorkOrder, now};

/// How much of a command's output file is read: its end.
const OUTPUT_END: u64 = 64_000;

/// A control request to the Claude Code these tasks are in, and its answer's `response`.
pub(super) trait Calls: Send + Sync {
    fn call(&self, request: Value) -> BoxFuture<'_, io::Result<Value>>;
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Task {
    kind: String,
    description: String,
    tool_use: Option<String>,
    since: u64,
    order: Option<WorkOrder>,
    #[serde(default)]
    backgrounded: bool,
    #[serde(default)]
    notified: bool,
    #[serde(default)]
    stopping: bool,
    /// Its id in the bar, for a command.
    shell: Option<String>,
    output_file: Option<String>,
    /// What it printed when last read.
    last: Option<Printed>,
}

impl Task {
    fn service(&self, known: &Known) -> bool {
        self.kind == "local_bash" && self.tool_use.as_ref().and_then(|id| known.commands.get(id))
            .is_some_and(|command| crate::background::service(command))
    }

    fn awaiting_notification(&self) -> bool {
        self.backgrounded && !self.notified && !self.stopping
    }
}

/// How many finished tasks and unreferenced tool commands a thread remembers.
const TASK_KEPT: usize = 128;
const COMMAND_KEPT: usize = 128;

#[derive(Default, Deserialize, Serialize)]
struct Known {
    tasks: HashMap<String, Task>,
    /// Those Claude Code says it has going now.
    live: HashSet<String>,
    /// Each Bash or Monitor call's command, by its call.
    commands: HashMap<String, String>,
    /// Recent task and command IDs in the order they were seen (not saved).
    #[serde(skip)]
    task_order: VecDeque<String>,
    #[serde(skip)]
    command_order: VecDeque<String>,
    /// A completed task still holds its conversation until the next turn ends.
    #[serde(default)]
    completing: HashMap<String, Completion>,
    /// Durably admitted results are no longer pending holder completions. Keep only
    /// their work hold until the inbox handles them; older readers won't replay them.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    routed: HashMap<String, RoutedCompletion>,
    /// Tasks whose result Claude Code already gave its model in a turn that has ended, by that
    /// turn's last frame. Their task_notification may still come, even to the next resident.
    /// Older readers ignore them.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    delivered: HashMap<String, u64>,
}

/// Claude's Monitor can follow a task's output long after the task has ended. Count
/// the task itself, whose end comes through task_notification or the live list. Match
/// only a plain follow of Claude's task file, optionally filtered as in Monitor.
fn output_watch(command: &str) -> bool {
    static WATCH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let file = r#"["']?/[^;'"`$&|<>\s]*/claude(?:-\d+)?/[^;'"`$&|<>\s]+/tasks/[\w-]+\.output["']?"#;
        let tail = r"tail\s+(?:-n\s+\+1\s+)?-f\s+";
        regex::Regex::new(&format!(
            r#"^(?:{tail}{file}|f={file};\s*{tail}"?\$f"?)(?:\s*\|\s*grep\s+(?:[^;"'`$&|<>\n]|"[^"`$\n]*"|'[^'\n]*')+)?$"#
        )).expect("Claude output watch")
    });
    command.contains("/tasks/") && WATCH.is_match(command.trim())
}

impl Known {
    // A task can start before it ever appears in a live list. Keep its identity and
    // delivery history without claiming it was listed (or inferring an end on omission).
    fn pending(&self, id: &str, task: &Task) -> bool {
        task.awaiting_notification() && !self.watches_output(id)
    }

    /// Keep only live, unfinished or recently finished tasks, and commands for those tasks or
    /// recently seen. A background task without its notification yet is never pruned: its result
    /// may still arrive. Only finished entries count toward the recent limit.
    fn prune(&mut self) {
        let pinned = |known: &Self, id: &str| {
            known.live.contains(id)
                || known.completing.contains_key(id)
                || known.routed.contains_key(id)
                || known.tasks.get(id).is_some_and(Task::awaiting_notification)
        };
        if self.tasks.len() > TASK_KEPT {
            let mut recent = 0;
            let mut keep = HashSet::new();
            for id in self.task_order.iter().rev() {
                let held = pinned(self, id);
                if held || recent < TASK_KEPT {
                    if !held {
                        recent += 1;
                    }
                    keep.insert(id.clone());
                }
            }
            self.tasks.retain(|id, _| keep.contains(id));
            let tasks = &self.tasks;
            self.task_order.retain(|id| tasks.contains_key(id));
        }
        let tasks = &self.tasks;
        self.delivered.retain(|id, _| tasks.contains_key(id));
        if self.commands.len() > COMMAND_KEPT {
            let referenced: HashSet<&str> = self
                .tasks
                .values()
                .filter_map(|task| task.tool_use.as_deref())
                .collect();
            let mut recent = 0;
            let mut keep = HashSet::new();
            for id in self.command_order.iter().rev() {
                let used = referenced.contains(id.as_str());
                if used || recent < COMMAND_KEPT {
                    if !used {
                        recent += 1;
                    }
                    keep.insert(id.clone());
                }
            }
            self.commands.retain(|id, _| keep.contains(id));
            let commands = &self.commands;
            self.command_order.retain(|id| commands.contains_key(id));
        }
    }

    fn remember_task(&mut self, id: &str) {
        if let Some(at) = self.task_order.iter().position(|held| held == id) {
            self.task_order.remove(at);
        }
        self.task_order.push_back(id.to_owned());
    }

    fn watches_output(&self, id: &str) -> bool {
        self.tasks.get(id)
            .and_then(|task| task.tool_use.as_ref())
            .and_then(|call| self.commands.get(call))
            .is_some_and(|command| output_watch(command))
    }
}

/// Kept until a turn has acted on the completion; the holder also keeps these facts across
/// a resident reconnect between the task ending and the turn being admitted.
#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Completion {
    helper: Helper,
    pub sequence: u64,
    pub text: String,
    pub message: Value,
    #[serde(default)]
    pub handling: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct RoutedCompletion {
    helper: Helper,
    sequence: u64,
    pub receipt: String,
    /// Native delivery of this exact task began, but its result is not yet recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_from: Option<u64>,
}

impl RoutedCompletion {
    pub fn task_id(&self) -> &str {
        &self.helper.id
    }
}

impl Completion {
    pub fn task_id(&self) -> &str {
        &self.helper.id
    }

    pub fn receipt_id(&self, holder: &str) -> String {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(
            serde_json::to_vec(&(holder, &self.helper)).expect("completion identity"),
        );
        format!("msg_{hash:x}")
    }
}

/// First frame needed to recover a background completion that has not ended its turn.
pub(super) fn completion_replay(saved: &Value) -> Option<u64> {
    let known = serde_json::from_value::<Known>(saved.clone()).ok()?;
    known
        .completing
        .values()
        .map(|completion| completion.sequence.saturating_sub(1))
        .chain(known.routed.values().map(|completion| {
            completion
                .native_from
                .unwrap_or(completion.sequence)
                .saturating_sub(1)
        }))
        .min()
}

/// One Claude Code's tasks, for its conversation.
#[derive(Clone)]
pub(super) struct Tasks {
    session: String,
    cwd: String,
    background: Background,
    known: Arc<Mutex<Known>>,
    calls: Arc<dyn Calls>,
}

impl Tasks {
    pub fn new(session: &str, cwd: &str, background: Background, calls: Arc<dyn Calls>) -> Self {
        Self {
            session: session.to_owned(),
            cwd: cwd.to_owned(),
            background,
            known: Arc::default(),
            calls,
        }
    }

    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Commands or tasks it keeps going: closing it would end them.
    pub fn keeps_working(&self) -> bool {
        let known = self.known();
        !known.live.is_empty() || !known.completing.is_empty() || !known.routed.is_empty()
            || known.tasks.iter().any(|(id, task)| known.pending(id, task))
    }

    pub fn live_ids(&self) -> HashSet<String> {
        let known = self.known();
        known
            .live
            .iter()
            .chain(known.completing.keys())
            .cloned()
            .collect()
    }

    pub fn snapshot(&self) -> Value {
        let known = self.known();
        let tasks: HashMap<_, _> = known
            .tasks
            .iter()
            .filter(|(id, task)| {
                known.live.contains(*id) || known.completing.contains_key(*id) || known.pending(id, task)
            })
            .map(|(id, task)| {
                let mut task = task.clone();
                if !known.live.contains(id) {
                    // COMPAT(2027-03-11): Older readers restore every saved shell. Keep only
                    // shells confirmed by the live list, even when waiting for a notification.
                    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                    task.shell = None;
                }
                (id.clone(), task)
            })
            .collect();
        if tasks.is_empty() && known.completing.is_empty() && known.routed.is_empty() && known.live.is_empty() {
            return Value::Null;
        }
        let commands = tasks
            .values()
            .filter_map(|task| task.tool_use.as_ref())
            .filter_map(|id| {
                known
                    .commands
                    .get(id)
                    .map(|command| (id.clone(), command.clone()))
            })
            .collect();
        json!(Known {
            delivered: known
                .delivered
                .iter()
                .filter(|(id, _)| tasks.contains_key(*id))
                .map(|(id, through)| (id.clone(), *through))
                .collect(),
            tasks,
            live: known.live.clone(),
            commands,
            task_order: VecDeque::new(),
            command_order: VecDeque::new(),
            completing: known.completing.clone(),
            routed: known.routed.clone(),
        })
    }

    pub fn restore(&self, saved: Value) {
        let Ok(mut known) = serde_json::from_value::<Known>(saved) else {
            return;
        };
        known.live = known.live.iter().filter(|id| !known.watches_output(id)).cloned().collect();
        known.task_order = known.tasks.keys().cloned().collect();
        known.command_order = known.commands.keys().cloned().collect();
        *self.known() = known;
        let jobs: Vec<_> = {
            let known = self.known();
            known
                .tasks
                .iter()
                .filter(|(id, _)| known.live.contains(*id))
                .filter_map(|(id, task)| {
                    let shell = task.shell.clone()?;
                    Some((
                        id.clone(),
                        crate::background::Command {
                            id: shell,
                            running: true,
                            command: task
                                .tool_use
                                .as_ref()
                                .and_then(|call| known.commands.get(call))
                                .cloned()
                                .unwrap_or_else(|| task.description.clone()),
                            title: Some(task.description.clone()),
                            cwd: self.cwd.clone(),
                            exit: None,
                            session: self.session.clone(),
                            started: task.since,
                            order: task.order.clone().unwrap_or_else(WorkOrder::next),
                            foreground: false,
                        },
                    ))
                })
                .collect()
        };
        for (id, job) in jobs {
            self.background.restore(
                job,
                Arc::new(ClaudeCommand {
                    task: id,
                    known: self.known.clone(),
                    calls: self.calls.clone(),
                    background: self.background.clone(),
                }),
            );
        }
        self.tell_tasks();
    }

    /// What it said, for what it has going.
    pub fn frame(&self, message: &Value) -> bool {
        match (message["type"].as_str(), message["subtype"].as_str()) {
            (Some("assistant"), _) => self.calls_in(message),
            (Some("system"), Some(subtype)) => match subtype {
                "task_started" => self.started(message),
                "task_updated" => self.updated(message),
                "task_notification" => self.notified(message),
                "background_tasks_changed" => self.changed(message),
                _ => return false,
            },
            _ => return false,
        }
        {
            let mut known = self.known();
            known.prune();
        }
        self.tell_tasks();
        true
    }

    /// Name a background-task tool from the task facts Claude already reported.
    pub fn describe_tool(&self, event: &mut crate::session::TurnEvent) {
        use crate::session::{ToolState, TurnEvent};
        let TurnEvent::Tool {
            name,
            state,
            metadata,
            ..
        } = event
        else {
            return;
        };
        if !matches!(name.as_str(), "taskstop" | "taskoutput") {
            return;
        }
        let input = match state {
            ToolState::Running { input }
            | ToolState::Completed { input, .. }
            | ToolState::Failed { input, .. } => input,
            ToolState::Streaming(_) => return,
        };
        let Some(id) = input["task_id"]
            .as_str()
            .or_else(|| input["taskId"].as_str())
        else {
            return;
        };
        let known = self.known();
        let Some(task) = known.tasks.get(id) else {
            return;
        };
        if !task.description.is_empty() {
            input["title"] = json!(task.description);
        }
        metadata.insert("task_type".into(), json!(task.kind));
    }

    /// Each Bash or Monitor call's command, for the bar to name it by.
    fn calls_in(&self, message: &Value) {
        let Some(content) = message["message"]["content"].as_array() else {
            return;
        };
        let mut known = self.known();
        for part in content {
            if part["type"] == "tool_use"
                && matches!(part["name"].as_str(), Some("Bash" | "Monitor"))
                && let (Some(id), Some(command)) =
                    (part["id"].as_str(), part["input"]["command"].as_str())
            {
                if !known.commands.contains_key(id) {
                    known.command_order.push_back(id.to_owned());
                }
                known.commands.insert(id.to_owned(), command.to_owned());
            }
        }
    }

    fn started(&self, message: &Value) {
        let id = string(&message["task_id"]);
        {
            let mut known = self.known();
            let was = known.tasks.get(&id).cloned().unwrap_or_default();
            let kind = message["task_type"]
                .as_str()
                .map_or(was.kind.clone(), str::to_owned);
            known.remember_task(&id);
            known.tasks.insert(
                id.clone(),
                Task {
                    kind,
                    backgrounded: message["is_backgrounded"]
                        .as_bool()
                        .unwrap_or(was.backgrounded)
                        && message["ambient"] != true,
                    notified: false,
                    stopping: false,
                    description: message["description"]
                        .as_str()
                        .map_or(was.description.clone(), str::to_owned),
                    tool_use: message["tool_use_id"]
                        .as_str()
                        .map(str::to_owned)
                        .or(was.tool_use.clone()),
                    since: if was.since > 0 { was.since } else { now() },
                    order: was.order.clone().or_else(|| Some(WorkOrder::next())),
                    ..was
                },
            );
        }
        if message["is_backgrounded"] == true && message["ambient"] != true {
            self.shell_for(&id);
        }
    }

    fn updated(&self, message: &Value) {
        if message["patch"]["is_backgrounded"] == true {
            let id = string(&message["task_id"]);
            if let Some(task) = self.known().tasks.get_mut(&id) {
                task.backgrounded = true;
            }
            self.shell_for(&id);
        }
    }

    fn notified(&self, message: &Value) {
        let id = string(&message["task_id"]);
        let ended = {
            let mut known = self.known();
            known.live.remove(&id);
            let Some(task) = known.tasks.get_mut(&id) else {
                return;
            };
            task.notified = true;
            if let Some(file) = message["output_file"].as_str() {
                task.output_file = Some(file.to_owned());
            }
            task.shell.clone()
        };
        if let Some(shell) = ended {
            let summary = message["summary"].as_str().unwrap_or_default();
            let exit = exit_code(summary).or((message["status"] == "completed").then_some(0));
            self.background.end(&shell, exit);
        }
    }

    /// A task may disappear from Claude Code's live list before it reports the completion.
    /// Reserve the follow-up now; use the exact notification if it arrives, or these facts
    /// if this CLI never reports one. The native child lane itself holds subagents until their
    /// notification, so an omitted child needs no separate reservation here.
    pub fn disappeared(&self, message: &Value) -> Vec<Value> {
        if message["subtype"] != "background_tasks_changed" {
            return Vec::new();
        }
        let Some(listed) = message["tasks"].as_array() else {
            return Vec::new();
        };
        let live: HashSet<_> = listed
            .iter()
            .filter_map(|task| task["task_id"].as_str())
            .collect();
        let known = self.known();
        let mut gone = Vec::new();
        for id in &known.live {
            let Some(task) = known.tasks.get(id) else {
                continue;
            };
            if live.contains(id.as_str())
                || task.notified
                || task.stopping
                || task.kind == "local_agent"
            {
                continue;
            }
            gone.push(json!({
                "type":"system", "subtype":"task_notification", "task_id":id,
                "task_type":task.kind, "tool_use_id":task.tool_use,
                "summary":format!("Claude Code no longer lists this background task as running: {}", task.description),
            }));
        }
        gone.sort_by(|a, b| a["task_id"].as_str().cmp(&b["task_id"].as_str()));
        gone
    }

    pub fn mark_stopping(&self, id: &str, stopping: bool) {
        if let Some(task) = self.known().tasks.get_mut(id) {
            task.stopping = stopping;
        }
    }

    /// Before removing a native command or subagent, retain its place in the work list until
    /// its completion has been handled. The watcher must never see idle in this gap.
    pub fn keep_completion(
        &self,
        sequence: u64,
        message: &Value,
        background_child: bool,
    ) -> Option<String> {
        if message["subtype"] != "task_notification" {
            return None;
        }
        let id = message["task_id"].as_str()?;
        let text = self.ended(message)?;
        {
            let mut known = self.known();
            let task = known.tasks.get(id)?;
            let updating = known.completing.contains_key(id);
            if known.watches_output(id)
                || known.routed.contains_key(id)
                || task.stopping
                || task.notified && !updating
                || !(task.backgrounded
                    || background_child
                    || task.shell.is_some()
                    || known.live.contains(id))
            {
                return None;
            }
            let helper = Helper {
                id: id.into(),
                since: task.since,
                order: task.order.clone(),
            };
            if let Some(completion) = known.completing.get_mut(id) {
                completion.message = message.clone();
                completion.text = text.clone();
            } else {
                known.completing.insert(
                    id.into(),
                    Completion {
                        helper,
                        sequence,
                        text: text.clone(),
                        message: message.clone(),
                        handling: false,
                    },
                );
            }
            if let Some(task) = known.tasks.get_mut(id) {
                task.notified = true;
            }
        }
        self.tell_tasks();
        Some(text)
    }

    pub fn completion_reserved(&self, id: &str) -> bool {
        self.known().completing.contains_key(id)
    }

    pub fn completing(&self) -> Vec<Completion> {
        let mut completing: Vec<_> = self.known().completing.values().cloned().collect();
        completing.sort_by_key(|completion| completion.sequence);
        completing
    }

    pub fn resume_from(&self, id: &str, sequence: u64) {
        if let Some(completion) = self.known().completing.get_mut(id) {
            completion.sequence = sequence;
        }
    }

    pub fn mark_pending(&self, id: &str) {
        if let Some(completion) = self.known().completing.get_mut(id) {
            completion.handling = false;
        }
    }

    pub fn mark_handling(&self, id: &str) {
        if let Some(completion) = self.known().completing.get_mut(id) {
            completion.handling = true;
        }
    }

    pub fn mark_routed(&self, id: &str, receipt: String) {
        let mut known = self.known();
        if let Some(completion) = known.completing.remove(id) {
            known.routed.insert(
                id.into(),
                RoutedCompletion {
                    helper: completion.helper,
                    sequence: completion.sequence,
                    receipt,
                    native_from: None,
                },
            );
        }
        drop(known);
        self.tell_tasks();
    }

    pub fn routed(&self) -> Vec<RoutedCompletion> {
        self.known().routed.values().cloned().collect()
    }

    pub fn has_routed(&self) -> bool {
        !self.known().routed.is_empty()
    }

    pub fn routed_native_started(&self, ids: &[String], sequence: u64) -> bool {
        let mut known = self.known();
        let mut changed = false;
        for id in ids {
            if let Some(completion) = known.routed.get_mut(id)
                && completion.native_from.is_none()
            {
                completion.native_from = Some(sequence);
                changed = true;
            }
        }
        changed
    }

    pub fn clear_routed_native(&self) {
        for completion in self.known().routed.values_mut() {
            completion.native_from = None;
        }
    }

    /// The turn Claude Code gave this task's result in ended at `through`.
    pub fn mark_delivered(&self, id: &str, through: u64) {
        self.known().delivered.insert(id.into(), through);
    }

    pub fn delivered(&self, id: &str) -> bool {
        self.known().delivered.contains_key(id)
    }

    /// The task started again, or has a new result under way, unless `sequence` is a replayed
    /// frame from before its delivery ended.
    pub fn renew_delivery(&self, id: &str, sequence: u64) {
        let mut known = self.known();
        if known
            .delivered
            .get(id)
            .is_some_and(|through| sequence > *through)
        {
            known.delivered.remove(id);
        }
    }

    pub fn finish_completion(&self, id: &str) {
        let mut known = self.known();
        known.completing.remove(id);
        known.routed.remove(id);
        drop(known);
        self.tell_tasks();
    }

    pub fn finish_completions(&self) {
        let mut known = self.known();
        known.completing.clear();
        known.routed.clear();
        drop(known);
        self.tell_tasks();
    }

    pub fn finish_turn_completions(&self, pending: &HashSet<String>) {
        self.known().completing.retain(|id, _| pending.contains(id));
        self.tell_tasks();
    }

    /// What the conversation says of a task that ended (its `task_notification`), for a turn
    /// Claude Code begins after it: None for one it never said it had.
    pub fn ended(&self, message: &Value) -> Option<String> {
        let known = self.known();
        let task = known.tasks.get(message["task_id"].as_str()?)?;
        let how = match message["status"].as_str() {
            Some("completed") | None => "finished",
            Some(status) => status,
        };
        Some(if task.kind == "local_bash" {
            format!("A command left running in the background {how}.")
        } else {
            format!("A task it had going {how}.")
        })
    }

    fn changed(&self, message: &Value) {
        let listed: Vec<&Value> = message["tasks"]
            .as_array()
            .map(|tasks| {
                tasks
                    .iter()
                    .filter(|task| task["ambient"] != true)
                    .collect()
            })
            .unwrap_or_default();
        let ids: Vec<String> = listed.iter().map(|task| string(&task["task_id"])).collect();
        let gone: Vec<String> = {
            let mut known = self.known();
            known.live = ids.iter().filter(|id| !known.watches_output(id)).cloned().collect();
            for task in &listed {
                let id = string(&task["task_id"]);
                let was = known.tasks.get(&id).cloned().unwrap_or_default();
                known.remember_task(&id);
                known.tasks.insert(
                    id,
                    Task {
                        backgrounded: true,
                        kind: task["task_type"]
                            .as_str()
                            .map_or(was.kind.clone(), str::to_owned),
                        description: task["description"]
                            .as_str()
                            .map_or(was.description.clone(), str::to_owned),
                        since: if was.since > 0 { was.since } else { now() },
                        order: was.order.clone().or_else(|| Some(WorkOrder::next())),
                        ..was
                    },
                );
            }
            known
                .tasks
                .iter()
                .filter(|(id, task)| task.shell.is_some() && !known.live.contains(*id))
                .filter_map(|(_, task)| task.shell.clone())
                .collect()
        };
        for id in &ids {
            self.shell_for(id);
        }
        for shell in gone {
            self.background.end(&shell, None);
        }
    }

    /// A command it left running, in the bar.
    fn shell_for(&self, id: &str) {
        let (command, title, since, order) = {
            let known = self.known();
            let Some(task) = known.tasks.get(id) else {
                return;
            };
            if task.shell.is_some() || task.kind != "local_bash" || known.watches_output(id) {
                return;
            }
            let command = task
                .tool_use
                .as_ref()
                .and_then(|call| known.commands.get(call))
                .cloned()
                .unwrap_or_else(|| task.description.clone());
            (
                command,
                task.description.clone(),
                task.since,
                task.order.clone().unwrap_or_else(WorkOrder::next),
            )
        };
        let source = Arc::new(ClaudeCommand {
            task: id.to_owned(),
            known: self.known.clone(),
            calls: self.calls.clone(),
            background: self.background.clone(),
        });
        let shell = Background::new_id();
        self.background.restore(
            crate::background::Command {
                id: shell.clone(),
                running: true,
                command,
                title: Some(title),
                cwd: self.cwd.clone(),
                exit: None,
                session: self.session.clone(),
                started: since,
                order,
                foreground: false,
            },
            source,
        );
        if let Some(task) = self.known().tasks.get_mut(id) {
            task.shell = Some(shell);
        }
    }

    /// What it keeps going that's neither a command (in the bar) nor a subagent's session.
    pub fn helpers(&self) -> Vec<Helper> {
        let known = self.known();
        let mut tasks: Vec<Helper> = known
            .live
            .iter()
            .filter_map(|id| {
                let task = known.tasks.get(id)?;
                (task.shell.is_none() && task.kind != "local_bash" && task.kind != "local_agent")
                    .then(|| Helper {
                        id: id.clone(),
                        since: task.since,
                        order: task.order.clone(),
                    })
            })
            .collect();
        tasks.sort_by_key(|task| task.since);
        tasks
    }

    pub(super) fn service(&self, id: &str) -> bool {
        let known = self.known();
        known.tasks.get(id).is_some_and(|task| task.service(&known))
    }

    fn tell_tasks(&self) {
        let helpers = self.helpers();
        let known = self.known();
        let results = || known.completing.keys().chain(known.routed.keys());
        self.background.set_tasks_with_completions(
            &self.session,
            helpers,
            known.completing.values().map(|result| result.helper.clone()).collect(),
            known.routed.values().map(|result| result.helper.clone()).collect(),
            results().filter_map(|id| {
                let task = known.tasks.get(id)?;
                (task.kind == "local_bash" && !task.service(&known))
                    .then(|| task.since.saturating_add(crate::background::AT_WORK_LIMIT))
            }).max(),
            results().any(|id| known.tasks.get(id).is_none_or(|task| !task.service(&known))),
        );
    }

    /// Claude Code stopped (or crashed): what it left running went with it.
    pub fn gone(&self) {
        let shells: Vec<String> = {
            let mut known = self.known();
            known.live.clear();
            known.completing.clear();
            known.routed.clear();
            known.delivered.clear();
            let shells = known
                .tasks
                .values()
                .filter_map(|task| task.shell.clone())
                .collect();
            known.tasks.clear();
            known.task_order.clear();
            known.commands.clear();
            known.command_order.clear();
            shells
        };
        for shell in shells {
            self.background.end(&shell, None);
        }
        self.background.set_tasks(&self.session, Vec::new());
    }
}

/// A command Claude Code left running, read and stopped through it.
struct ClaudeCommand {
    task: String,
    known: Arc<Mutex<Known>>,
    calls: Arc<dyn Calls>,
    background: Background,
}

impl ClaudeCommand {
    fn task(&self) -> Option<Task> {
        self.known
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .tasks
            .get(&self.task)
            .cloned()
    }

    fn remember(&self, printed: &Printed) {
        if let Some(task) = self
            .known
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .tasks
            .get_mut(&self.task)
        {
            task.last = Some(printed.clone());
        }
    }
}

impl CommandSource for ClaudeCommand {
    /// The end of what it printed: from its file once Claude Code names it, or as Claude Code
    /// reads it.
    fn output(&self) -> BoxFuture<'_, Printed> {
        Box::pin(async move {
            let task = self.task();
            if let Some(file) = task.as_ref().and_then(|task| task.output_file.clone())
                && let Ok(printed) = file_end(&file).await
                && printed.total > 0
            {
                self.remember(&printed);
                return printed;
            }
            let request = json!({"subtype":"get_task_output","task_id":self.task});
            if let Ok(response) = self.calls.call(request).await {
                let printed = Printed {
                    output: response["output"].as_str().unwrap_or_default().to_owned(),
                    total: response["total_bytes"].as_u64().unwrap_or_default(),
                };
                if printed.total > 0 || !printed.output.is_empty() {
                    self.remember(&printed);
                    return printed;
                }
            }
            task.and_then(|task| task.last).unwrap_or_default()
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(task) = self
                .known
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .tasks
                .get_mut(&self.task)
            {
                task.stopping = true;
            }
            let request = json!({"subtype":"stop_task","task_id":self.task});
            if self.calls.call(request).await.is_err() {
                // Claude Code is gone, and the command with it.
                if let Some(task) = self
                    .known
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .tasks
                    .get_mut(&self.task)
                {
                    task.stopping = false;
                }
                let known = self.task();
                if let Some(shell) = known.and_then(|task| task.shell) {
                    self.background.end(&shell, None);
                }
            }
        })
    }
}

async fn file_end(file: &str) -> io::Result<Printed> {
    let mut file = tokio::fs::File::open(file).await?;
    let size = file.metadata().await?.len();
    let from = size.saturating_sub(OUTPUT_END);
    file.seek(io::SeekFrom::Start(from)).await?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).await?;
    Ok(Printed {
        output: String::from_utf8_lossy(&bytes).into_owned(),
        total: from + bytes.len() as u64,
    })
}

fn string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The exit code a summary names ("exit code 1").
/// Only a proven successful completion may wait in the routine inbox. Claude
/// may label a shell task completed while its summary reports a nonzero exit.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum CompletionOutcome {
    Success,
    Failure,
    Unknown,
}

pub(super) fn completion_outcome(message: &Value) -> CompletionOutcome {
    if message["summary"]
        .as_str()
        .and_then(exit_code)
        .is_some_and(|code| code != 0)
    {
        return CompletionOutcome::Failure;
    }
    match message["status"].as_str() {
        Some("completed") => CompletionOutcome::Success,
        Some(_) => CompletionOutcome::Failure,
        None => CompletionOutcome::Unknown,
    }
}

fn exit_code(summary: &str) -> Option<i32> {
    let lower = summary.to_lowercase();
    let (_, rest) = lower.split_once("exit code")?;
    let rest = rest.trim_start();
    let end = rest
        .char_indices()
        .find(|(index, char)| !(char.is_ascii_digit() || (*index == 0 && *char == '-')))
        .map_or(rest.len(), |(index, _)| index);
    rest[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Answers;

    impl Calls for Answers {
        fn call(&self, request: Value) -> BoxFuture<'_, io::Result<Value>> {
            Box::pin(async move {
                Ok(if request["subtype"] == "get_task_output" {
                    json!({"output":"ready on :3000\n","total_bytes":15})
                } else {
                    json!({})
                })
            })
        }
    }

    #[test]
    fn claude_output_watches_do_not_outlive_the_build_in_processes() {
        let background = Background::default();
        let tasks = Tasks::new("ses_a", "/work", background.clone(), Arc::new(Answers));
        for (id, name, command) in [
            ("build", "Bash", "cargo build"),
            ("watch", "Monitor", "f=/tmp/claude-501/project/session/tasks/build.output; tail -n +1 -f $f | grep --line-buffered error"),
            ("direct", "Bash", "tail -f /tmp/claude-501/project/session/tasks/build.output"),
            ("logs", "Bash", "tail -f /work/service.log"),
        ] {
            tasks.frame(&json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":id,"name":name,"input":{"command":command}}
            ]}}));
            tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":id,
                "task_type":"local_bash","tool_use_id":id,"is_backgrounded":true}));
        }
        let live = |ids: &[&str]| json!({"type":"system","subtype":"background_tasks_changed",
            "tasks":ids.iter().map(|id| json!({"task_id":id,"task_type":"local_bash"})).collect::<Vec<_>>()});
        tasks.frame(&live(&["build", "watch", "direct", "logs"]));
        assert!(background.running("ses_a", false).iter().any(|job| job.command == "cargo build"));
        tasks.frame(&json!({"type":"system","subtype":"task_notification","task_id":"build","status":"completed"}));
        tasks.frame(&live(&["watch", "direct", "logs"]));
        let jobs = background.running("ses_a", false);
        assert_eq!(jobs.iter().map(|job| job.command.as_str()).collect::<Vec<_>>(), ["tail -f /work/service.log"]);
        // The actor reserves a completion for a task disappearing from the list.
        let remaining = live(&["watch", "direct"]);
        for gone in tasks.disappeared(&remaining) {
            tasks.keep_completion(1, &gone, false).unwrap();
        }
        tasks.frame(&remaining);
        tasks.finish_completion("logs");
        assert!(!tasks.keeps_working());
        assert!(tasks.snapshot().is_null());
    }

    #[tokio::test]
    async fn a_command_it_leaves_running_shows_in_the_bar_until_it_ends() {
        let background = Background::default();
        let tasks = Tasks::new("ses_a", "/work", background.clone(), Arc::new(Answers));
        tasks.frame(&json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"tool1","name":"Bash","input":{"command":"npm run dev","run_in_background":true}}
        ]}}));
        tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":"t1","task_type":"local_bash",
            "description":"Start the dev server","tool_use_id":"tool1","is_backgrounded":true}));
        tasks.frame(
            &json!({"type":"system","subtype":"background_tasks_changed","tasks":[
                {"task_id":"t1","task_type":"local_bash","description":"Start the dev server"},
                {"task_id":"t2","task_type":"remote_agent","description":"Review"}
            ]}),
        );
        let work = background.work(false);
        assert_eq!(work["ses_a"].commands[0].command, "npm run dev");
        assert_eq!(work["ses_a"].commands[0].title.as_deref(), Some("Start the dev server"));
        assert_eq!(
            work["ses_a"]
                .tasks
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            ["t2"]
        );
        assert!(tasks.keeps_working());
        let shell = work["ses_a"].commands[0].id.clone();
        assert_eq!(
            background.output(&shell, 0, None).await.unwrap().output,
            "ready on :3000\n"
        );
        // It ends: the bar lets it go, with its exit.
        tasks.frame(&json!({"type":"system","subtype":"task_notification","task_id":"t1","status":"completed",
            "tool_use_id":"tool1","summary":"exit code 3"}));
        assert_eq!(background.command(&shell).unwrap().exit, Some(3));
        assert!(background.work(false)["ses_a"].commands.is_empty());
        tasks.gone();
        assert!(background.work(false).is_empty());
        assert!(!tasks.keeps_working());
    }

    #[test]
    fn a_delivered_result_is_kept_with_its_task_and_older_snapshots_still_open() {
        let tasks = || Tasks::new("ses_a", "/work", Background::default(), Arc::new(Answers));
        let first = tasks();
        for id in ["A", "B"] {
            first.frame(&json!({"type":"system","subtype":"task_started","task_id":id,
                "task_type":"local_bash","is_backgrounded":true}));
        }
        first.frame(&json!({"type":"system","subtype":"background_tasks_changed","tasks":[
            {"task_id":"A","task_type":"local_bash"},{"task_id":"B","task_type":"local_bash"}
        ]}));
        // Nothing new is written until a result was delivered.
        let older = first.snapshot();
        assert!(older.get("delivered").is_none());

        first.mark_delivered("A", 20);
        first.mark_delivered("ended long ago", 4);
        let saved = first.snapshot();
        assert_eq!(saved["delivered"], json!({"A":20}));

        let next = tasks();
        next.restore(saved);
        assert!(next.delivered("A") && !next.delivered("B"));
        next.renew_delivery("A", 12);
        assert!(next.delivered("A"), "a replayed start isn't a new one");
        next.renew_delivery("A", 21);
        assert!(!next.delivered("A"));

        // One saved before deliveries were kept: its tasks go on, and their ends are news.
        let old = tasks();
        old.restore(older);
        assert!(old.keeps_working() && !old.delivered("A"));
        let end = json!({"type":"system","subtype":"task_notification","task_id":"A","status":"completed"});
        assert!(old.keep_completion(30, &end, false).is_some());
    }

    #[test]
    fn exit_codes_as_summaries_say_them() {
        assert_eq!(exit_code("exit code 0"), Some(0));
        assert_eq!(exit_code("Failed with Exit Code -1."), Some(-1));
        assert_eq!(exit_code("İş Exit Code12"), Some(12));
        assert_eq!(exit_code("İş exit code"), None);
        assert_eq!(exit_code("done"), None);
    }

    #[test]
    fn old_tool_commands_and_tasks_are_forgotten() {
        let background = Background::default();
        let tasks = Tasks::new("ses_a", "/work", background.clone(), Arc::new(Answers));
        // A Monitor still following a task stays; one that ended is forgotten.
        tasks.frame(&json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"call_watch","name":"Monitor",
                "input":{"command":"tail -f /tmp/claude-501/project/session/tasks/build.output"}}
        ]}}));
        tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":"watching",
            "task_type":"local_bash","tool_use_id":"call_watch","is_backgrounded":true}));
        for i in 0..500 {
            let call = format!("call{i}");
            let task = format!("task{i}");
            tasks.frame(&json!({"type":"assistant","message":{"content":[
                {"type":"tool_use","id":call,"name":"Bash","input":{"command":format!("echo {i}")}}
            ]}}));
            tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":task,
                "task_type":"local_bash","tool_use_id":call,"is_backgrounded":true}));
            tasks.frame(&json!({"type":"system","subtype":"task_notification","task_id":task,
                "status":"completed"}));
            if i == 0 {
                tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":"ended_watch",
                    "task_type":"local_bash","tool_use_id":"call_watch","is_backgrounded":true}));
                tasks.frame(&json!({"type":"system","subtype":"task_notification","task_id":"ended_watch",
                    "status":"completed"}));
            }
        }
        tasks.frame(&json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
        {
            let known = tasks.known();
            assert!(known.tasks.len() <= TASK_KEPT + 1, "{} tasks kept", known.tasks.len());
            assert!(known.commands.len() <= COMMAND_KEPT + TASK_KEPT + 1, "{} commands kept", known.commands.len());
            assert!(known.tasks.contains_key("watching"), "the running Monitor is kept");
            assert!(!known.tasks.contains_key("ended_watch"), "an ended Monitor is forgotten");
            assert!(!known.tasks.contains_key("task0"));
            assert!(!known.commands.contains_key("call0"));
        }
        tasks.frame(&json!({"type":"system","subtype":"task_notification","task_id":"watching",
            "status":"completed"}));
        assert!(!tasks.known().tasks.contains_key("watching"), "once its Monitor ended too");
    }

    #[test]
    fn a_running_local_agent_survives_many_finished_tasks_for_its_result() {
        let tasks = Tasks::new("ses_a", "/work", Background::default(), Arc::new(Answers));
        tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":"long_agent",
            "task_type":"local_agent","is_backgrounded":false}));
        tasks.frame(&json!({"type":"system","subtype":"background_tasks_changed","tasks":[
            {"task_id":"long_agent","task_type":"local_agent"}
        ]}));
        for i in 0..300 {
            let task = format!("done{i}");
            tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":task,
                "task_type":"local_bash","is_backgrounded":false}));
            tasks.frame(&json!({"type":"system","subtype":"task_notification","task_id":task,
                "status":"completed"}));
        }
        // It drops out of the live list without `disappeared` making an end for a local_agent.
        tasks.frame(&json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
        let end = json!({"type":"system","subtype":"task_notification","task_id":"long_agent",
            "status":"completed","summary":"exit code 0"});
        assert!(tasks.keep_completion(301, &end, false).is_some(), "the running agent's result is still known");
        tasks.frame(&end);
        assert!(tasks.completion_reserved("long_agent"));
    }

    #[test]
    fn an_unlisted_background_task_can_finish_after_a_restart() {
        for with_live_peer in [false, true] {
            let new = || Tasks::new("ses_a", "/work", Background::default(), Arc::new(Answers));
            let first = new();
            for id in ["pending", "delivered"] {
                first.frame(&json!({"type":"system","subtype":"task_started","task_id":id,
                    "task_type":"local_bash","is_backgrounded":true}));
            }
            first.mark_delivered("delivered", 3);
            if with_live_peer {
                first.frame(&json!({"type":"system","subtype":"background_tasks_changed",
                    "tasks":[{"task_id":"peer","task_type":"remote_agent"}]}));
            }

            let next = new();
            next.restore(first.snapshot());
            assert!(next.keeps_working());
            let end = json!({"type":"system","subtype":"task_notification",
                "task_id":"pending","status":"completed"});
            assert!(next.keep_completion(4, &end, false).is_some());
            assert_eq!(next.completing()[0].task_id(), "pending");
            assert!(next.delivered("delivered"));
            assert!(next.disappeared(&json!({"subtype":"background_tasks_changed",
                "tasks":[{"task_id":"peer"}]})).is_empty());
            next.frame(&end);
            next.finish_completion("pending");
            assert!(next.keep_completion(5, &end, false).is_none());
        }
    }

    #[test]
    fn a_backgrounded_task_never_listed_live_survives_until_its_notification() {
        let background = Background::default();
        let tasks = Tasks::new("ses_a", "/work", background.clone(), Arc::new(Answers));
        tasks.frame(&json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"call_sleep","name":"Bash","input":{"command":"sleep 30"}}
        ]}}));
        tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":"sleepy",
            "task_type":"local_bash","tool_use_id":"call_sleep","is_backgrounded":true}));
        assert!(background.running("ses_a", false).iter().any(|job| job.command == "sleep 30"));
        for i in 0..300 {
            let task = format!("done{i}");
            tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":task,
                "task_type":"local_bash","is_backgrounded":false}));
            tasks.frame(&json!({"type":"system","subtype":"task_notification","task_id":task,
                "status":"completed"}));
        }
        let end = json!({"type":"system","subtype":"task_notification","task_id":"sleepy",
            "status":"completed"});
        assert!(tasks.keep_completion(301, &end, false).is_some(), "the background task's result is still known");
        tasks.frame(&end);
        assert!(tasks.completion_reserved("sleepy"));
        assert!(!background.running("ses_a", false).iter().any(|job| job.command == "sleep 30"),
            "its background command ended with its notification");
    }

    #[test]
    fn gone_forgets_the_dead_process_tasks_and_commands() {
        let background = Background::default();
        let tasks = Tasks::new("ses_a", "/work", background.clone(), Arc::new(Answers));
        tasks.frame(&json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":"call_sleep","name":"Bash","input":{"command":"sleep 30"}}
        ]}}));
        tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":"sleepy",
            "task_type":"local_bash","tool_use_id":"call_sleep","is_backgrounded":true}));
        assert!(tasks.known().tasks.len() == 1 && tasks.known().commands.len() == 1);
        tasks.gone();
        {
            let known = tasks.known();
            assert!(known.tasks.is_empty() && known.task_order.is_empty());
            assert!(known.commands.is_empty() && known.command_order.is_empty());
            assert!(known.live.is_empty() && known.completing.is_empty());
            assert!(known.routed.is_empty() && known.delivered.is_empty());
        }
        assert!(!background.running("ses_a", false).iter().any(|job| job.command == "sleep 30"));
    }

    #[test]
    fn foreground_and_ambient_tasks_are_not_pinned() {
        let tasks = Tasks::new("ses_a", "/work", Background::default(), Arc::new(Answers));
        for i in 0..150 {
            tasks.frame(&json!({"type":"system","subtype":"task_started",
                "task_id":format!("fg{i}"),"task_type":"local_bash","is_backgrounded":false}));
            tasks.frame(&json!({"type":"system","subtype":"task_started",
                "task_id":format!("amb{i}"),"task_type":"local_bash","is_backgrounded":true,"ambient":true}));
        }
        let known = tasks.known();
        assert!(known.tasks.len() <= TASK_KEPT + 1, "{} tasks kept", known.tasks.len());
        assert!(!known.tasks.contains_key("fg0") && !known.tasks.contains_key("amb0"));
    }

    #[test]
    fn a_disappeared_task_is_finished_once_its_completion_is_kept() {
        let background = Background::default();
        let tasks = Tasks::new("ses_a", "/work", background.clone(), Arc::new(Answers));
        tasks.frame(&json!({"type":"system","subtype":"task_started","task_id":"gone_task",
            "task_type":"local_bash","description":"a task","is_backgrounded":true}));
        tasks.frame(&json!({"type":"system","subtype":"background_tasks_changed","tasks":[
            {"task_id":"gone_task","task_type":"local_bash"}
        ]}));
        let message = json!({"type":"system","subtype":"background_tasks_changed","tasks":[]});
        let gone = tasks.disappeared(&message);
        assert_eq!(gone.len(), 1);
        assert!(tasks.keep_completion(10, &gone[0], false).is_some());
        tasks.frame(&message);
        let known = tasks.known();
        assert!(known.tasks.get("gone_task").is_some_and(|task| task.notified));
        assert!(known.completing.contains_key("gone_task"));
        drop(known);
        assert!(background.command_waits(now()).contains_key("ses_a"));
        tasks.finish_completion("gone_task");
        assert!(background.command_waits(now()).is_empty());
    }
}
