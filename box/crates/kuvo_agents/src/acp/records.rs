//! The native agent's own records. One deadline already follows prompt completion; the same
//! read discovers its children and projects their changed steps. No extra process or timer.
use crate::{
    session::{
        Delivery, EventEnvelope, ModelRef, Outcome, TextKind, ToolOutput, ToolState, TurnError,
        TurnEvent, TurnSink,
    },
    subagent::{ChildTurn, Messages, Task},
};
use serde::{Deserialize, Deserializer};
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
#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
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
#[derive(Clone, Default, Deserialize)]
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
            messages: Messages::unavailable(&model.provider),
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
    let mut args = call
        .args
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "toolAction" | "toolSummary"))
        .map(|(key, value)| (key.clone(), decoded(value)))
        .collect::<Map<_, _>>();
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
                args.insert("description".into(), description);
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
    if !steps.last().is_some_and(|step| {
        step.kind == Kind::PlannerResponse && step.status == Status::Done && step.calls.is_empty()
    }) {
        return false;
    }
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
    steps
        .iter()
        .filter(|step| step.status == Status::Running)
        .all(|step| {
            step.content
                .split_once("task id: ")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .is_some_and(|task| arrived.get(task).is_some_and(|last| *last > step.index))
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
                self.handle = Some(
                    sink.resume_subagent(
                        &self.id,
                        format!(
                            "msg_{}_native_{}",
                            self.id.trim_start_matches("ses_"),
                            step.index
                        ),
                        false,
                    )
                    .await?,
                );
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
        Ok(())
    }
}

pub(super) struct Records {
    brain: PathBuf,
    parent: Parent,
    children: BTreeMap<String, Child>,
    child_ids: regex::Regex,
}
impl Records {
    pub fn new(brain: PathBuf) -> Self {
        Self {
            brain,
            parent: Parent::default(),
            children: BTreeMap::new(),
            child_ids: regex::Regex::new(r#""conversationId"\s*:\s*"([^"]+)""#)
                .expect("native record pattern"),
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
    ) -> io::Result<bool> {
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
                if step.kind != Kind::InvokeSubagent {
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
                    sink.event(envelope(TurnEvent::Tool {
                        id: call.clone(),
                        name: "subagent".into(),
                        state: ToolState::Running {
                            input: input.clone(),
                        },
                        metadata: Map::new(),
                    }))
                    .await?;
                    sink.event(envelope(TurnEvent::Tool {
                        id: call,
                        name: "subagent".into(),
                        state: ToolState::Completed {
                            input,
                            content: vec![ToolOutput::Text("Started.".into())],
                        },
                        metadata: Map::from_iter([("sessionID".into(), json!(child))]),
                    }))
                    .await?;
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
    pub fn answer(&self, mark: i64, sent: u64, said: &str, length: usize) -> Option<i64> {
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
