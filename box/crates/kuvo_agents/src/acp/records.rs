//! The native agent's own records. One deadline already follows prompt completion; the same
//! read discovers its children and projects their changed steps. No extra process or timer.
use super::tools;
use crate::{
    session::{
        Delivery, EventEnvelope, ModelRef, Outcome, TextKind, ToolOutput, ToolState, TurnError,
        TurnEvent, TurnSink,
    },
    subagent::{ChildTurn, Messages, Task},
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::{self, BufRead},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Kind {
    UserInput,
    PlannerResponse,
    SystemMessage,
    InvokeSubagent,
    #[default]
    #[serde(other)]
    Other,
}
#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Status {
    Running,
    Done,
    Error,
    Failed,
    Canceled,
    #[default]
    #[serde(other)]
    Other,
}
#[derive(Clone, Deserialize)]
struct Call {
    #[serde(default)]
    name: String,
    #[serde(default, deserialize_with = "nullable")]
    args: Map<String, Value>,
}
#[derive(Clone, Deserialize)]
struct Step {
    #[serde(rename = "step_index")]
    index: i64,
    #[serde(default, rename = "type")]
    kind: Kind,
    #[serde(default)]
    status: Status,
    #[serde(default, rename = "created_at")]
    created: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    content: String,
    #[serde(default, rename = "tool_calls", deserialize_with = "nullable")]
    calls: Vec<Call>,
    #[serde(default, rename = "truncated_fields", deserialize_with = "nullable")]
    truncated: Vec<String>,
}
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    at: SystemTime,
    len: u64,
}
fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    Some(Stamp {
        at: meta.modified().ok()?,
        len: meta.len(),
    })
}
fn read(path: &Path) -> Vec<Step> {
    let Ok(file) = fs::File::open(path) else {
        return vec![];
    };
    io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok())
        .collect()
}
fn file(brain: &Path, id: &str, full: bool) -> Option<PathBuf> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    Some(brain.join(id).join(".system_generated/logs").join(if full {
        "transcript_full.jsonl"
    } else {
        "transcript.jsonl"
    }))
}
#[derive(Default)]
struct Parent {
    id: String,
    stamp: Option<Stamp>,
    steps: Arc<Vec<Step>>,
    dirty: bool,
    seen: BTreeSet<i64>,
    pending: VecDeque<Requested>,
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Requested {
    role: Option<String>,
    type_name: Option<String>,
    prompt: Option<String>,
    model: Option<String>,
}
impl Requested {
    fn task(&self, id: &str, model: &ModelRef) -> Task {
        Task {
            native_id: None,
            call: format!("agy-subagent:{id}"),
            title: self
                .role
                .clone()
                .or_else(|| self.type_name.clone())
                .unwrap_or_else(|| "A subagent's task".into()),
            prompt: self.prompt.clone(),
            agent: self.type_name.clone().filter(|kind| kind != "self"),
            model: model.clone(),
            requested_model: self
                .model
                .clone()
                .filter(|model| !model.trim().is_empty())
                .map(|model| model.trim().to_owned()),
            background: false,
            messages: Messages::unavailable(),
        }
    }
}
struct Child {
    native: String,
    id: String,
    handle: Option<ChildTurn>,
    stamp: Option<Stamp>,
    shown: BTreeMap<i64, Status>,
    open: VecDeque<Tool>,
    tools: bool,
    turn: Option<ChildStart>,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
enum ChildStart {
    Initial,
    Continued(i64),
}
impl ChildStart {
    fn turn(self, id: &str) -> String {
        let id = id.trim_start_matches("ses_");
        match self {
            Self::Initial => format!("msg_{id}_task"),
            Self::Continued(index) => format!("msg_{id}_native_{index}"),
        }
    }
}
#[derive(Serialize, Deserialize)]
struct SavedChild {
    native: String,
    id: String,
    shown: BTreeMap<i64, Status>,
    turn: Option<ChildStart>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Link {
    position: u64,
    child: String,
    call: String,
    input: Value,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Checkpoint {
    seen: BTreeSet<i64>,
    pending: VecDeque<Requested>,
    children: Vec<SavedChild>,
    links: Vec<Link>,
}
struct Tool {
    id: String,
    name: String,
    input: Value,
}
impl Tool {
    fn event(&self, state: ToolState) -> TurnEvent {
        TurnEvent::Tool {
            id: self.id.clone(),
            name: self.name.clone(),
            state,
            metadata: Map::new(),
        }
    }
    fn running(&self) -> TurnEvent {
        self.event(ToolState::Running {
            input: self.input.clone(),
        })
    }
    fn settled(&self, step: &Step) -> TurnEvent {
        let result = step
            .content
            .lines()
            .filter(|line| !line.starts_with("Created At:") && !line.starts_with("Completed At:"))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned();
        let content = if result.is_empty() {
            vec![]
        } else {
            vec![ToolOutput::Text(result.clone())]
        };
        if matches!(
            step.status,
            Status::Error | Status::Failed | Status::Canceled
        ) {
            self.event(ToolState::Failed {
                input: self.input.clone(),
                content,
                error: TurnError {
                    kind: "agent".into(),
                    message: if result.is_empty() {
                        "The tool failed.".into()
                    } else {
                        result
                    },
                    status: None,
                    limit: None,
                },
            })
        } else {
            self.event(ToolState::Completed {
                input: self.input.clone(),
                content,
            })
        }
    }
}
fn followed_tool(id: String, call: &Call) -> Tool {
    let mut args = tools::without_notes(&call.args);
    for value in args.values_mut() {
        *value = decoded(value);
    }
    // (As it is, nothing added or left out: the box finds whose call it serves by its exact
    // name and arguments.)
    if let Some((name, input)) = tools::recorded_mcp_call(&call.name, &args) {
        return Tool { id, name, input };
    }
    let description = call
        .args
        .get("toolSummary")
        .map(decoded)
        .unwrap_or(Value::Null);
    let at = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| args.get(*key).cloned())
            .unwrap_or(Value::Null)
    };
    let (name, input) = match call.name.as_str() {
        "run_command" => (
            "shell",
            json!({"command":at(&["CommandLine","Command"]),"cwd":at(&["Cwd"]),"description":description}),
        ),
        "view_file" => ("read", json!({"path":at(&["AbsolutePath","File"])})),
        "write_to_file" => (
            "write",
            json!({"path":at(&["TargetFile"]),"content":at(&["CodeContent"])}),
        ),
        "replace_file_content" | "multi_replace_file_content" => (
            "edit",
            json!({"path":at(&["TargetFile"]),"description":description}),
        ),
        "grep_search" => (
            "grep",
            json!({"pattern":at(&["Query"]),"path":at(&["SearchPath"])}),
        ),
        "list_dir" => ("list", json!({"path":at(&["DirectoryPath"])})),
        "find_by_name" => (
            "glob",
            json!({"pattern":at(&["Pattern"]),"path":at(&["SearchDirectory"])}),
        ),
        "read_url_content" => ("webfetch", json!({"url":at(&["Url"])})),
        "search_web" => ("websearch", json!({"query":at(&["query","Query"])})),
        name => {
            if !description.is_null() {
                args.entry("description").or_insert(description);
            }
            (
                if name.is_empty() { "tool" } else { name },
                Value::Object(args),
            )
        }
    };
    let mut input = input;
    if let Some(fields) = input.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    Tool {
        id,
        name: name.into(),
        input,
    }
}
fn decoded(value: &Value) -> Value {
    value
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| value.clone())
}
fn envelope(event: TurnEvent) -> EventEnvelope {
    EventEnvelope {
        position: None,
        delivery: Delivery::Live,
        event,
    }
}
fn completed(steps: &[Step]) -> bool {
    steps.last().is_some_and(|step| {
        step.kind == Kind::PlannerResponse && step.status == Status::Done && step.calls.is_empty()
    }) && !tasks_running(steps)
}

/// Whether a command it left running in the background (a step that says "running as a
/// background task with task id: …") or a subagent it started (a step that says "Created the
/// following subagent: {"conversationId": …}") hasn't said it ended yet: a message from that task
/// or subagent after it. Meanwhile its prompt isn't over, though its last words ("Waiting for the
/// reviewer…") may read as an answer (#5666).
fn tasks_running(steps: &[Step]) -> bool {
    let mut arrived = BTreeMap::<&str, i64>::new();
    for step in steps.iter().filter(|step| step.kind == Kind::SystemMessage) {
        if let Some(sender) = step
            .content
            .split_whitespace()
            .find_map(|word| word.strip_prefix("sender="))
        {
            arrived
                .entry(sender)
                .and_modify(|last| *last = (*last).max(step.index))
                .or_insert(step.index);
        }
    }
    let tasks = steps
        .iter()
        .filter(|step| step.status == Status::Running)
        .map(|step| {
            let task = step
                .content
                .split_once("task id: ")
                .and_then(|(_, rest)| rest.split_whitespace().next());
            (step.index, task)
        });
    // (Its own tool's step says so: not words of the user's or its own that quote one.)
    let subagents = steps.iter().filter(|step| step.kind == Kind::Other).filter_map(|step| {
        let (_, rest) = step.content.split_once("Created the following subagent")?;
        let (_, rest) = rest.split_once("\"conversationId\"")?;
        let id = rest.split('"').nth(1)?;
        Some((step.index, Some(id)))
    });
    !tasks.chain(subagents).all(|(index, sender)| {
        sender.is_some_and(|sender| arrived.get(sender).is_some_and(|last| *last > index))
    })
}
impl Child {
    async fn read(&mut self, brain: &Path, sink: &dyn TurnSink) -> io::Result<()> {
        let Some(path) = file(brain, &self.native, false) else {
            return Ok(());
        };
        let Some(next) = stamp(&path) else {
            return Ok(());
        };
        if self.stamp == Some(next) {
            return Ok(());
        }
        let steps = read(&path);
        for step in &steps {
            let was = self.shown.get(&step.index).copied();
            if was == Some(step.status) {
                continue;
            }
            if self.handle.is_none() && was.is_none() {
                let start = ChildStart::Continued(step.index);
                self.handle = Some(
                    sink.resume_subagent(&self.id, start.turn(&self.id), false)
                        .await?,
                );
                self.turn = Some(start);
                self.tools = false;
                self.open.clear();
            }
            self.shown.insert(step.index, step.status);
            let Some(handle) = &self.handle else {
                continue;
            };
            if was.is_some() {
                continue;
            }
            match step.kind {
                Kind::UserInput | Kind::SystemMessage => {}
                Kind::PlannerResponse => {
                    if !step.content.trim().is_empty() {
                        if self.tools {
                            handle
                                .event(TurnEvent::StepEnded {
                                    usage: None,
                                    finish: None,
                                    error: None,
                                })
                                .await?;
                            handle.event(TurnEvent::StepStarted { model: None }).await?;
                            self.tools = false;
                        }
                        handle
                            .event(TurnEvent::TextDelta {
                                kind: TextKind::Text,
                                block: Some(format!("agy:{}", step.index)),
                                delta: step.content.clone(),
                            })
                            .await?;
                    }
                    for (index, call) in step.calls.iter().enumerate() {
                        let tool =
                            followed_tool(format!("{}:{}:{index}", self.native, step.index), call);
                        handle.event(tool.running()).await?;
                        self.open.push_back(tool);
                        self.tools = true;
                    }
                }
                _ => {
                    if let Some(tool) = self.open.pop_front() {
                        handle.event(tool.settled(step)).await?;
                    }
                }
            }
        }
        self.stamp = Some(next);
        if completed(&steps) {
            self.end(Outcome::Succeeded).await?;
        }
        Ok(())
    }
    async fn end(&mut self, outcome: Outcome) -> io::Result<()> {
        if let Some(handle) = self.handle.take() {
            handle.finish(outcome).await?;
        }
        self.turn = None;
        Ok(())
    }
}

pub(super) struct Records {
    brain: PathBuf,
    parent: Parent,
    children: BTreeMap<String, Child>,
    child_ids: regex::Regex,
    links: Vec<Link>,
    replay: VecDeque<Link>,
    frozen: bool,
}
impl Records {
    pub fn new(brain: PathBuf) -> Self {
        Self {
            brain,
            parent: Parent::default(),
            children: BTreeMap::new(),
            child_ids: regex::Regex::new(r#""conversationId"\s*:\s*"([^"]+)""#)
                .expect("native record pattern"),
            links: Vec::new(),
            replay: VecDeque::new(),
            frozen: false,
        }
    }
    fn load_parent(&mut self, id: &str) {
        if self.parent.id != id {
            self.parent = Parent {
                id: id.into(),
                ..Default::default()
            };
            self.children.clear();
        }
        let Some(path) = file(&self.brain, id, false) else {
            return;
        };
        let next = stamp(&path);
        if next.is_some() && self.parent.stamp != next {
            self.parent.steps = Arc::new(read(&path));
            self.parent.stamp = next;
            self.parent.dirty = true;
        }
    }
    pub fn start_turn(&mut self) {
        self.links.clear();
        self.replay.clear();
        self.frozen = false;
    }
    pub fn begin(&mut self, id: &str) -> i64 {
        let changed = self.parent.id != id;
        self.load_parent(id);
        if changed {
            self.parent
                .seen
                .extend(self.parent.steps.iter().map(|step| step.index));
            self.parent.dirty = false;
        }
        self.parent
            .steps
            .iter()
            .map(|step| step.index)
            .max()
            .unwrap_or(-1)
    }
    pub async fn poll(
        &mut self,
        id: &str,
        sink: &dyn TurnSink,
        model: &ModelRef,
        position: u64,
    ) -> io::Result<bool> {
        if self.frozen || !self.replay.is_empty() {
            return Ok(false);
        }
        self.load_parent(id);
        let steps = self.parent.steps.clone();
        let mut linked = false;
        if std::mem::take(&mut self.parent.dirty) {
            for step in steps.iter() {
                if step.status == Status::Running || !self.parent.seen.insert(step.index) {
                    continue;
                }
                for call in &step.calls {
                    if call.name == "invoke_subagent" {
                        if let Some(list) = call.args.get("Subagents") {
                            if let Ok(tasks) =
                                serde_json::from_value::<Vec<Requested>>(decoded(list))
                            {
                                self.parent.pending.extend(tasks);
                            }
                        }
                    }
                }
                // (agy names a started subagent with an INVOKE_SUBAGENT step, or with a GENERIC
                // step saying "Created the following subagent: {...}".)
                if step.kind != Kind::InvokeSubagent
                    && !(step.kind == Kind::Other && step.content.contains("Created the following subagent"))
                {
                    continue;
                }
                for capture in self.child_ids.captures_iter(&step.content) {
                    let native = capture[1].to_owned();
                    if self.children.contains_key(&native)
                        || file(&self.brain, &native, false).is_none()
                    {
                        continue;
                    }
                    let requested = self.parent.pending.pop_front().unwrap_or_default();
                    let task = requested.task(&native, model);
                    let call = task.call.clone();
                    let mut input = json!({"description":task.title});
                    if let Some(prompt) = &task.prompt {
                        input["prompt"] = json!(prompt);
                    }
                    if let Some(agent) = &task.agent {
                        input["agent"] = json!(agent);
                    }
                    let handle = sink.subagent(task).await?;
                    let child = handle.id().to_owned();
                    let link = Link {
                        position,
                        child: child.clone(),
                        call,
                        input,
                    };
                    Self::show_link(&link, sink).await?;
                    self.links.push(link);
                    self.children.insert(
                        native.clone(),
                        Child {
                            native,
                            id: child,
                            handle: Some(handle),
                            stamp: None,
                            shown: BTreeMap::new(),
                            open: VecDeque::new(),
                            tools: false,
                            turn: Some(ChildStart::Initial),
                        },
                    );
                    linked = true;
                }
            }
        }
        for child in self.children.values_mut() {
            child.read(&self.brain, sink).await?;
        }
        Ok(linked)
    }
    /// The prompt's answer in its record: the step with its last words, once nothing it left
    /// running since `from` (where its turn's first prompt stood) is still going.
    pub fn answer(&self, from: i64, mark: i64, sent: u64, said: &str, length: usize) -> Option<i64> {
        if length == 0 {
            return None;
        }
        let steps = &self.parent.steps;
        let input = steps
            .iter()
            .rev()
            .find(|step| step.kind == Kind::UserInput && step.index > mark)?;
        let at = input
            .created
            .as_deref()?
            .parse::<jiff::Timestamp>()
            .ok()?
            .as_millisecond();
        if at < (sent / 1000 * 1000) as i64 {
            return None;
        }
        let latest = steps.iter().max_by_key(|step| step.index)?;
        // (A prompt sent while a command or subagent was left running ends only with it, #5776.)
        let since: Vec<Step> = steps.iter().filter(|step| step.index > from.min(input.index)).cloned().collect();
        if tasks_running(&since) {
            return None;
        }
        if latest.index <= input.index
            || latest.kind != Kind::PlannerResponse
            || latest.status != Status::Done
            || !latest.calls.is_empty()
        {
            return None;
        }
        let matches = if latest.truncated.iter().any(|field| field == "content") {
            let step = read(&file(&self.brain, &self.parent.id, true)?)
                .into_iter()
                .find(|step| step.index == latest.index)?;
            step.content.len() == length && step.content.ends_with(said)
        } else {
            latest.content.len() == length && latest.content.ends_with(said)
        };
        matches.then_some(latest.index)
    }
    /// Whether a command or subagent left running since `from` goes on, as the prompt sent at
    /// `mark` works. `None` where the record doesn't have that prompt: it can't say.
    pub fn left_running(&self, from: i64, mark: i64) -> Option<bool> {
        let steps = &self.parent.steps;
        let input = steps.iter().rev().find(|step| step.kind == Kind::UserInput && step.index > mark)?;
        let since: Vec<Step> = steps.iter().filter(|step| step.index > from.min(input.index)).cloned().collect();
        Some(tasks_running(&since))
    }
    /// Whether the prompt sent at `mark` has had its say and only waits on a command or subagent
    /// left running since `from`: as `agy` then takes another prompt, answering this one at once,
    /// and that work's end comes within the newest (#5776).
    pub fn waiting_on_tasks(&self, from: i64, mark: i64) -> bool {
        let steps = &self.parent.steps;
        let Some(input) = steps
            .iter()
            .rev()
            .find(|step| step.kind == Kind::UserInput && step.index > mark)
        else {
            return false;
        };
        let since: Vec<Step> = steps
            .iter()
            .filter(|step| step.index > from.min(input.index))
            .cloned()
            .collect();
        steps.iter().max_by_key(|step| step.index).is_some_and(|latest| {
            latest.index > input.index
                && latest.kind == Kind::PlannerResponse
                && latest.status == Status::Done
                && latest.calls.is_empty()
        }) && tasks_running(&since)
    }
    // Unlike ACP frames, record-only task discoveries do not go through the
    // holder journal. Anchor their parent tool to the last processed native
    // update; child steps themselves are reconstructed from the native records.
    pub fn prepare(&mut self) -> Checkpoint {
        self.frozen = true;
        Checkpoint {
            seen: self.parent.seen.clone(),
            pending: self.parent.pending.clone(),
            links: self.links.clone(),
            children: self
                .children
                .values()
                .map(|child| SavedChild {
                    native: child.native.clone(),
                    id: child.id.clone(),
                    shown: child.shown.clone(),
                    turn: child.turn,
                })
                .collect(),
        }
    }
    pub(crate) fn unprepare(&mut self) {
        self.frozen = false;
    }
    pub async fn detach(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for child in self.children.values_mut() {
            if let Some(handle) = child.handle.take()
                && let Err(error) = handle.detach().await
            {
                result = Err(error);
            }
        }
        result
    }
    pub async fn restore(
        &mut self,
        id: &str,
        note: Checkpoint,
        sink: &dyn TurnSink,
    ) -> io::Result<()> {
        self.start_turn();
        self.begin(id);
        self.parent.seen = note.seen;
        self.parent.pending = note.pending;
        self.parent.dirty = true;
        self.replay = note.links.clone().into();
        self.links = note.links;
        for saved in note.children {
            let mut shown = saved.shown;
            let handle = if let Some(start) = saved.turn {
                match start {
                    ChildStart::Initial => shown.clear(),
                    ChildStart::Continued(index) => shown.retain(|step, _| *step < index),
                }
                Some(
                    sink.resume_subagent(&saved.id, start.turn(&saved.id), false)
                        .await?,
                )
            } else {
                None
            };
            self.children.insert(
                saved.native.clone(),
                Child {
                    native: saved.native,
                    id: saved.id,
                    handle,
                    stamp: None,
                    shown,
                    open: VecDeque::new(),
                    tools: false,
                    turn: saved.turn,
                },
            );
        }
        Ok(())
    }
    async fn show_link(link: &Link, sink: &dyn TurnSink) -> io::Result<()> {
        sink.event(envelope(TurnEvent::Tool {
            id: link.call.clone(),
            name: "subagent".into(),
            state: ToolState::Running {
                input: link.input.clone(),
            },
            metadata: Map::new(),
        }))
        .await?;
        sink.event(envelope(TurnEvent::Tool {
            id: link.call.clone(),
            name: "subagent".into(),
            state: ToolState::Completed {
                input: link.input.clone(),
                content: vec![ToolOutput::Text("Started.".into())],
            },
            metadata: Map::from_iter([("sessionID".into(), json!(link.child))]),
        }))
        .await
    }
    pub(crate) async fn replay_through(&mut self, position: u64, sink: &dyn TurnSink) -> io::Result<bool> {
        let mut linked = false;
        while self
            .replay
            .front()
            .is_some_and(|link| link.position <= position)
        {
            let link = self.replay.pop_front().expect("checked");
            Self::show_link(&link, sink).await?;
            linked = true;
        }
        Ok(linked)
    }

    pub async fn end(&mut self, outcome: &Outcome) -> io::Result<()> {
        let child_outcome = if matches!(outcome, Outcome::Succeeded) {
            Outcome::Succeeded
        } else {
            Outcome::Interrupted
        };
        for child in self.children.values_mut() {
            child.end(child_outcome.clone()).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::tools::{KnownTools, kuvo_tool};

    /// A subagent's call, from a line of its record as `agy` writes one: each argument's value is
    /// JSON of its own in a string.
    fn recorded(name: &str, args: Value) -> (String, Value) {
        let args: Map<_, _> = args
            .as_object()
            .expect("arguments")
            .iter()
            .map(|(key, value)| (key.clone(), Value::from(value.to_string())))
            .collect();
        written(name, Value::Object(args))
    }

    fn written(name: &str, args: Value) -> (String, Value) {
        let line = json!({"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":name,"args":args}]});
        let step: Step = serde_json::from_str(&line.to_string()).expect("a step");
        let tool = followed_tool("call".into(), &step.calls[0]);
        (tool.name, tool.input)
    }

    /// The same call as `agy` says it over ACP, for its own conversation.
    fn over_acp(name: &str, input: Value) -> (String, Value) {
        let wrapped = name == "call_mcp_tool";
        let call = json!({"toolCallId":"call","name":name,"kind":if wrapped { "execute" } else { "other" },
            "title":if wrapped { "MCP Tool".to_owned() } else { format!("Run {name}") },"rawInput":input});
        kuvo_tool(call.as_object().expect("a call"), &KnownTools::default())
    }

    // (The box serves a Work Queue or Vault call only where the conversation, or a subagent of its,
    // has that very call running: by its tool's name and exactly the arguments the tool got.)
    #[test]
    fn a_subagents_call_of_kuvos_tools_is_the_one_its_conversation_would_show() {
        let calls = [
            ("queue_show", json!({"item":"#5"})),
            // (Text that reads as a number stays text, and a null that clears a field stays.)
            ("queue_show", json!({"item":"5"})),
            ("queue_update", json!({"item":5,"due":null,"labels":["Bug"]})),
            ("vault_items", json!({})),
            // (Its `arguments` are a field of its own, not a wrapper.)
            ("call_tool", json!({"name":"queue_labels","arguments":{"queue":"mine"}})),
        ];
        for (tool, args) in calls {
            let expected = (format!("kuvo_{tool}"), args.clone());
            let mut noted = args.clone();
            noted["toolSummary"] = json!("What it does");
            noted["toolAction"] = json!("Doing it");
            let named = format!("mcp_kuvo_{tool}");
            assert_eq!(recorded(&named, noted.clone()), expected);
            assert_eq!(over_acp(&named, noted), expected);
            let wrapped = json!({"Arguments":args,"ServerName":"kuvo","ToolName":tool,"toolSummary":"What it does"});
            assert_eq!(recorded("call_mcp_tool", wrapped.clone()), expected);
            assert_eq!(over_acp("call_mcp_tool", wrapped), expected);
        }
    }

    #[test]
    fn a_subagents_other_calls_never_pass_for_kuvos() {
        // A tool of its own by the same name, or another server's.
        assert_eq!(recorded("queue_show", json!({"item":"#5"})).0, "queue_show");
        assert_eq!(recorded("mcp_other_queue_show", json!({"item":"#5"})).0, "mcp_other_queue_show");
        assert_eq!(
            recorded("call_mcp_tool", json!({"Arguments":{"item":"#5"},"ServerName":"other","ToolName":"queue_show"})),
            ("other_queue_show".into(), json!({"item":"#5"}))
        );
        // However its server is named, the box's check never takes it as Kuvo's.
        for (server, tool) in [("other", "queue_show"), ("Kuvo", "queue_show"), ("kuvo_queue", "show")] {
            let (name, _) = recorded("call_mcp_tool", json!({"Arguments":{"item":"#5"},"ServerName":server,"ToolName":tool}));
            assert!(!kuvo_store::own_tools::calls(&name, "queue_show"), "{server}'s {tool}: {name}");
        }
        for name in ["mcp_other_queue_show", "mcp_Kuvo_queue_show"] {
            assert!(!kuvo_store::own_tools::calls(&recorded(name, json!({"item":"#5"})).0, "queue_show"), "{name}");
        }
        // An argument the tool has no field for still counts.
        assert_eq!(recorded("mcp_kuvo_vault_items", json!({"kind":"key"})).1, json!({"kind":"key"}));
        // Arguments cut short aren't a call without any, and one that names no tool isn't Kuvo's.
        let cut = written("call_mcp_tool", json!({"Arguments":"{\"item\":\"#","ServerName":"\"kuvo\"","ToolName":"\"vault_items\""}));
        assert_eq!(cut.0, "call_mcp_tool");
        assert_eq!(recorded("call_mcp_tool", json!({"Arguments":{},"ServerName":"kuvo"})).0, "call_mcp_tool");
    }

    #[test]
    fn a_subagents_own_tools_keep_their_words() {
        assert_eq!(
            recorded("schedule", json!({"DurationSeconds":1,"toolSummary":"Set a timer","toolAction":"Waiting"})),
            ("schedule".into(), json!({"DurationSeconds":1,"description":"Set a timer"}))
        );
        assert_eq!(
            recorded("run_command", json!({"CommandLine":"ls","toolSummary":"List files"})),
            ("shell".into(), json!({"command":"ls","description":"List files"}))
        );
        // (A description the call itself gives isn't replaced by the note.)
        assert_eq!(
            recorded("mcp_other_make", json!({"description":"Its own","toolSummary":"Make one"})).1,
            json!({"description":"Its own"})
        );
    }
}
