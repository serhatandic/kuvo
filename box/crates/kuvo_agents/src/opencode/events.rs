//! What OpenCode's server says of a session's turn, as the conversation's events: its steps, words
//! and thinking, tool calls, summaries and how the turn ended.

use std::collections::HashMap;

use serde_json::{Map, Value};

use super::server::Kind;
use crate::output_tail::{OUTPUT_LIMIT, keep_last_chars};
use crate::session::{
    Limit, MessageRead, ModelRef, Outcome, TextKind, ToolOutput, ToolState, TurnError, TurnEvent,
    Usage,
};

/// One session's turn as its events come.
#[derive(Clone, Default)]
pub(crate) struct Projection {
    /// The step it's on (its assistant message), so a retried step isn't started twice.
    step: Option<String>,
    /// The model OpenCode reported on the current step.
    step_model: Option<String>,
    /// How much of each block of words or thinking was told already.
    told: HashMap<String, usize>,
    /// On feeds without ordinals each block end advances to the next
    /// native part. Snapshot reads always supply an ordinal.
    next_block: HashMap<String, u64>,
    tools: HashMap<String, Tool>,
    // Native IDs and byte counts, never the answer bodies. A transcript
    // overlaps both the previous read and events queued during this read.
    ended_steps: std::collections::HashSet<String>,
    ended_tools: std::collections::HashSet<String>,
    /// Once a read and the feed overlap, the offset of a queued delta
    /// isn't known. Use whole blocks from then on, appending their suffix.
    whole: std::collections::HashSet<String>,
    /// A usage limit it met and is waiting out.
    pub limit: Option<Limit>,
}

#[derive(Clone, Default)]
struct Tool {
    name: String,
    input: Value,
    streamed: String,
    metadata: Map<String, Value>,
    /// What its command printed so far while it runs (its last characters), told as its
    /// running output; its result, once it ends, is OpenCode's own (stopped, it keeps this).
    printed: Option<String>,
}

/// How a turn ended, as OpenCode said.
pub(super) enum Ended {
    Succeeded,
    Interrupted,
    Failed(TurnError),
}

impl Projection {
    fn block(&mut self, kind: Kind, message: &str, data: &Value) -> String {
        let what = if matches!(kind, Kind::TextDelta | Kind::TextEnded) { "text" } else { "reasoning" };
        let ordinal = data["ordinal"].as_u64().unwrap_or_else(|| {
            let next = self.next_block.entry(format!("{what}-{message}")).or_default();
            let ordinal = *next;
            if matches!(kind, Kind::TextEnded | Kind::ReasoningEnded) { *next += 1; }
            ordinal
        });
        format!("{what}-{message}-{ordinal}")
    }

    /// The conversation's events for one of the session's own.
    pub fn on(&mut self, kind: Kind, data: &Value) -> Vec<TurnEvent> {
        let mut events = Vec::new();
        let message = data["assistantMessageID"].as_str().unwrap_or("");
        if matches!(kind, Kind::ToolInputStarted | Kind::ToolInputDelta | Kind::ToolCalled
            | Kind::ToolProgress | Kind::ToolSucceeded | Kind::ToolFailed)
            && data["id"].as_str().is_some_and(|id| self.ended_tools.contains(id))
        {
            return events;
        }
        match kind {
            Kind::StepStarted => {
                if self.step.as_deref() == Some(message) || self.ended_steps.contains(message) {
                    return events;
                }
                self.step = Some(message.to_owned());
                let model = model_ref(&data["model"]);
                self.step_model = model
                    .as_ref()
                    .map(|model| model.id.trim())
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
                events.push(TurnEvent::StepStarted { model });
            }
            Kind::TextDelta | Kind::ReasoningDelta if self.whole.contains(message) => {}
            Kind::TextDelta | Kind::ReasoningDelta => {
                let block = self.block(kind, message, data);
                let delta = data["delta"].as_str().unwrap_or("").to_owned();
                *self.told.entry(block.clone()).or_default() += delta.len();
                if !delta.is_empty() {
                    events.push(text(kind, block, delta));
                }
            }
            Kind::TextEnded | Kind::ReasoningEnded => {
                // (What it didn't stream, told at once.)
                let block = self.block(kind, message, data);
                let whole = data["text"].as_str().unwrap_or("");
                let told = self.told.entry(block.clone()).or_default();
                if let Some(rest) = whole.get(*told..).filter(|rest| !rest.is_empty()) {
                    *told = whole.len();
                    events.push(text(kind, block, rest.to_owned()));
                }
            }
            Kind::ToolInputStarted => {
                let id = data["id"].as_str().unwrap_or("").to_owned();
                let tool = self.tools.entry(id.clone()).or_default();
                tool.name = data["name"].as_str().unwrap_or("tool").to_owned();
                events.push(tool_event(&id, tool, ToolState::Streaming(String::new())));
            }
            Kind::ToolInputDelta => {
                let id = data["id"].as_str().unwrap_or("");
                if let Some(tool) = self.tools.get_mut(id) {
                    tool.streamed.push_str(data["delta"].as_str().unwrap_or(""));
                    let streamed = tool.streamed.clone();
                    events.push(tool_event(id, tool, ToolState::Streaming(streamed)));
                }
            }
            Kind::ToolCalled => {
                let id = data["id"].as_str().unwrap_or("").to_owned();
                let tool = self.tools.entry(id.clone()).or_default();
                if tool.name.is_empty() {
                    tool.name = data["name"].as_str().unwrap_or("tool").to_owned();
                }
                tool.input = data["input"].clone();
                let input = tool.input.clone();
                events.push(tool_event(&id, tool, ToolState::Running { input }));
            }
            Kind::ToolProgress => {
                let id = data["id"].as_str().unwrap_or("");
                if let Some(tool) = self.tools.get_mut(id) {
                    merge(&mut tool.metadata, &data["metadata"]);
                    let input = tool.input.clone();
                    events.push(tool_event(id, tool, ToolState::Running { input }));
                }
            }
            Kind::ToolSucceeded | Kind::ToolFailed => {
                let id = data["id"].as_str().unwrap_or("").to_owned();
                self.ended_tools.insert(id.clone());
                let mut tool = self.tools.remove(&id).unwrap_or_default();
                merge(&mut tool.metadata, &data["metadata"]);
                let content = outputs(&data["content"]);
                let input = tool.input.clone();
                let state = match kind {
                    Kind::ToolSucceeded => ToolState::Completed { input, content },
                    _ => ToolState::Failed {
                        input,
                        content,
                        error: error(&data["error"], "tool"),
                    },
                };
                events.push(tool_event(&id, &tool, state));
            }
            Kind::StepEnded | Kind::StepFailed => {
                if self.step.as_deref() != Some(message) {
                    return events;
                }
                self.ended_steps.insert(message.to_owned());
                self.step = None;
                let model = data["model"]["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .or_else(|| self.step_model.take());
                self.step_model = None;
                let mut usage = usage(&data["tokens"], data["cost"].as_f64());
                if let Some(usage) = &mut usage {
                    usage.model = model;
                }
                if kind == Kind::StepEnded {
                    events.push(TurnEvent::Context {
                        used: context(&data["tokens"]),
                        window: None,
                    });
                }
                let failed = (kind == Kind::StepFailed).then(|| error(&data["error"], "step"));
                events.push(TurnEvent::StepEnded {
                    usage,
                    finish: data["finish"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| failed.as_ref().map(|_| "error".into())),
                    error: failed,
                });
            }
            Kind::RetryScheduled => {
                if let Some(limit) = limit_of(&data["error"]) {
                    self.limit = Some(limit);
                }
                events.push(TurnEvent::Retrying(data["error"].clone()));
            }
            Kind::CompactionStarted => events.push(TurnEvent::CompactionStarted),
            Kind::CompactionEnded => {
                events.push(TurnEvent::ContextCleared);
                events.push(TurnEvent::CompactionEnded { succeeded: true });
            }
            Kind::CompactionFailed => events.push(TurnEvent::CompactionEnded { succeeded: false }),
            Kind::Renamed => {
                if let Some(title) = data["title"].as_str().filter(|title| !title.is_empty()) {
                    events.push(TurnEvent::Titled(title.to_owned()));
                }
            }
            _ => {}
        }
        events
    }

    /// A turn taken up from another resident: its rows as OpenCode keeps them (`rows`, its
    /// session's messages), from the message that began it (`first`) on, told again from the
    /// start (the resident writes the same rows over the ones it had); and how it ended, where it
    /// has. A message still under way is told as far as it's whole, and goes on from its events.
    pub(super) fn replay(&mut self, rows: &[Value], first: &str) -> (Vec<TurnEvent>, Option<Ended>) {
        let mut events = Vec::new();
        let Some(start) = rows.iter().position(|row| row["id"] == first) else {
            return (events, None);
        };
        let mut ended = None;
        for row in &rows[start + 1..] {
            match row["type"].as_str() {
                Some("assistant") => {
                    ended = None;
                    events.extend(self.replay_step(row));
                }
                Some("user") => {
                    ended = None;
                    events.extend(row["id"].as_str().map(read));
                }
                Some("synthetic") => ended = None,
                Some("idle") => {
                    ended = Ended::read(row);
                }
                _ => {}
            }
        }
        (events, ended)
    }

    fn replay_step(&mut self, row: &Value) -> Vec<TurnEvent> {
        let id = row["id"].as_str().unwrap_or("").to_owned();
        let done = !row["time"]["completed"].is_null() || row["outcome"].is_string()
            || self.ended_steps.contains(&id);
        self.whole.insert(id.clone());
        let mut events = self.on(
            Kind::StepStarted,
            &serde_json::json!({"assistantMessageID": id, "model": row["model"]}),
        );
        let parts = row["content"].as_array().map(Vec::as_slice).unwrap_or_default();
        let mut ordinals = [0_u64; 2];
        for part in parts {
            match part["type"].as_str() {
                Some(kind @ ("text" | "reasoning")) => {
                    let ordinal = &mut ordinals[usize::from(kind == "reasoning")];
                    let at = part["ordinal"].as_u64().unwrap_or(*ordinal);
                    *ordinal += 1;
                    let ended = if kind == "text" { Kind::TextEnded } else { Kind::ReasoningEnded };
                    events.extend(self.on(ended, &serde_json::json!({
                        "assistantMessageID":id, "ordinal":at, "text":part["text"],
                    })));
                }
                Some("tool") => {
                    let call = part["id"].as_str().unwrap_or("").to_owned();
                    if self.ended_tools.contains(&call) { continue; }
                    let state = &part["state"];
                    let mut tool = Tool {
                        name: part["name"].as_str().unwrap_or("tool").to_owned(),
                        input: state["input"].clone(),
                        ..Tool::default()
                    };
                    merge(&mut tool.metadata, &state["metadata"]);
                    let input = tool.input.clone();
                    let told = match state["status"].as_str() {
                        Some("completed") => ToolState::Completed {
                            input,
                            content: outputs(&state["content"]),
                        },
                        Some("error") => ToolState::Failed {
                            input,
                            content: outputs(&state["content"]),
                            error: error(&state["error"], "tool"),
                        },
                        _ => ToolState::Running { input },
                    };
                    let running = matches!(told, ToolState::Running { .. });
                    if running && self.tools.contains_key(&call) { continue; }
                    events.push(tool_event(&call, &tool, told));
                    if running {
                        self.tools.insert(call, tool);
                    } else {
                        self.tools.remove(&call);
                        self.ended_tools.insert(call);
                    }
                }
                _ => {}
            }
        }
        if done {
            let ended = serde_json::json!({
                "assistantMessageID": id, "finish": row["finish"], "cost": row["cost"], "tokens": row["tokens"],
            });
            events.extend(self.on(Kind::StepEnded, &ended));
        }
        events
    }

    /// What a tool it called was given.
    pub fn input(&self, call: &str) -> Option<&Value> {
        self.tools.get(call).map(|tool| &tool.input)
    }

    /// Its commands running now, as `(step, shell ID)`: OpenCode says the shell's ID as the
    /// command starts.
    pub fn shells(&self) -> Vec<(String, String)> {
        self.tools
            .iter()
            .filter_map(|(call, tool)| {
                let shell = tool.metadata.get("shellID")?.as_str()?;
                Some((call.clone(), shell.to_owned()))
            })
            .collect()
    }

    /// Its commands called with no shell named for them yet: waiting to be let go, or never
    /// started.
    pub fn unstarted(&self) -> impl Iterator<Item = &str> {
        self.tools
            .iter()
            .filter(|(_, tool)| {
                tool.name == "shell" && tool.input["command"].is_string() && !tool.metadata.contains_key("shellID")
            })
            .map(|(call, _)| call.as_str())
    }

    /// More of what a running command printed (`restart`: in place of what it showed), told
    /// as its step's running output. Nothing for a step that ended.
    pub fn printed(&mut self, call: &str, text: &str, restart: bool) -> Option<TurnEvent> {
        let tool = self.tools.get_mut(call)?;
        let printed = tool.printed.get_or_insert_default();
        if restart {
            printed.clear();
        }
        printed.push_str(text);
        keep_last_chars(printed, OUTPUT_LIMIT);
        let input = tool.input.clone();
        Some(tool_event(call, tool, ToolState::Running { input }))
    }

    pub fn is_subagent(&self, call: &str) -> bool {
        self.tools.get(call).is_some_and(|tool| tool.name == "subagent")
    }

    /// Tools still open when its turn ended: they ended with it.
    pub(super) fn end(&mut self, ended: &Ended) -> Vec<TurnEvent> {
        let mut events = Vec::new();
        for (id, tool) in self.tools.drain() {
            let input = tool.input.clone();
            let state = match ended {
                Ended::Succeeded => ToolState::Completed {
                    input,
                    content: Vec::new(),
                },
                Ended::Interrupted => ToolState::Failed {
                    input,
                    content: Vec::new(),
                    error: TurnError {
                        kind: "interrupted".into(),
                        message: "Stopped.".into(),
                        status: None,
                        limit: None,
                    },
                },
                Ended::Failed(error) => ToolState::Failed {
                    input,
                    content: Vec::new(),
                    error: error.clone(),
                },
            };
            events.push(tool_event(&id, &tool, state));
        }
        events
    }
}

impl Ended {
    /// Only a saved answer or idle row establishes a native result.
    pub fn read(row: &Value) -> Option<Self> {
        Some(match row["outcome"].as_str()? {
            "failed" => Self::Failed(error(&row["error"], "engine")),
            "interrupted" => Self::Interrupted,
            "succeeded" => Self::Succeeded,
            _ => return None,
        })
    }

    pub fn outcome(self, limit: Option<Limit>) -> Outcome {
        match self {
            Self::Succeeded => Outcome::Succeeded,
            // (Stopped to move on from a limit: the limit's.)
            Self::Interrupted => match limit {
                Some(limit) => Outcome::Failed(TurnError {
                    kind: "limit".into(),
                    message: "A usage limit was reached.".into(),
                    status: None,
                    limit: Some(limit),
                }),
                None => Outcome::Interrupted,
            },
            Self::Failed(mut error) => {
                if error.limit.is_none() && error.kind != kuvo_store::plan_refusal::KIND {
                    error.limit = limit;
                }
                Outcome::Failed(error)
            }
        }
    }
}

fn text(kind: Kind, block: String, delta: String) -> TurnEvent {
    TurnEvent::TextDelta {
        kind: if matches!(kind, Kind::TextDelta | Kind::TextEnded) {
            TextKind::Text
        } else {
            TextKind::Reasoning
        },
        block: Some(block),
        delta,
    }
}

fn tool_event(id: &str, tool: &Tool, state: ToolState) -> TurnEvent {
    let mut metadata = tool.metadata.clone();
    match (&state, &tool.printed) {
        (ToolState::Running { .. }, Some(printed)) => {
            metadata.insert("output".into(), printed.clone().into());
        }
        // (Stopped or failed, it keeps the last it showed: OpenCode's word on it says none. The
        // turn's steps keep it too, for every agent; told here, it's on the event itself.)
        (ToolState::Failed { .. }, Some(printed)) => {
            metadata
                .entry("output")
                .or_insert_with(|| printed.clone().into());
        }
        _ => {}
    }
    TurnEvent::Tool {
        id: id.to_owned(),
        name: tool.name.clone(),
        state,
        metadata,
    }
}

fn merge(into: &mut Map<String, Value>, from: &Value) {
    if let Some(from) = from.as_object() {
        for (key, value) in from {
            into.insert(key.clone(), value.clone());
        }
    }
}

pub(super) fn model_ref(model: &Value) -> Option<ModelRef> {
    Some(ModelRef {
        provider: model["providerID"].as_str()?.to_owned(),
        id: model["id"].as_str()?.to_owned(),
        variant: model["variant"]
            .as_str()
            .filter(|variant| *variant != "default")
            .map(str::to_owned),
    })
}

fn outputs(content: &Value) -> Vec<ToolOutput> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| match part["type"].as_str()? {
            "text" => Some(ToolOutput::Text(
                part["text"].as_str().unwrap_or("").to_owned(),
            )),
            "file" => Some(ToolOutput::File {
                uri: part["uri"]
                    .as_str()
                    .or_else(|| part["url"].as_str())?
                    .to_owned(),
                mime: part["mime"]
                    .as_str()
                    .unwrap_or("application/octet-stream")
                    .to_owned(),
                name: part["name"]
                    .as_str()
                    .or_else(|| part["filename"].as_str())
                    .map(str::to_owned),
            }),
            _ => None,
        })
        .collect()
}

fn usage(tokens: &Value, cost: Option<f64>) -> Option<Usage> {
    tokens.is_object().then(|| Usage {
        input: tokens["input"].as_u64().unwrap_or(0),
        output: tokens["output"].as_u64().unwrap_or(0),
        reasoning: tokens["reasoning"].as_u64().unwrap_or(0),
        cache_read: tokens["cache"]["read"].as_u64().unwrap_or(0),
        cache_write: tokens["cache"]["write"].as_u64().unwrap_or(0),
        cost,
        model: None,
    })
}

/// How much of its context a step used: what it read, wrote and kept.
fn context(tokens: &Value) -> Option<u64> {
    let input = tokens["input"].as_u64().filter(|input| *input > 0)?;
    let rest = [
        &tokens["output"],
        &tokens["reasoning"],
        &tokens["cache"]["read"],
        &tokens["cache"]["write"],
    ]
    .iter()
    .map(|value| value.as_u64().unwrap_or(0))
    .sum::<u64>();
    Some(input + rest)
}

pub(super) fn error(error: &Value, kind: &str) -> TurnError {
    let status = error["status"].as_u64().and_then(|value| u16::try_from(value).ok());
    let limit = limit_of(error);
    if limit.is_none()
        && let Some(error) = TurnError::billing(error["type"].as_str(), status, error["message"].as_str().unwrap_or_default()) {
        return error;
    }
    TurnError {
        kind: error["type"].as_str().unwrap_or(kind).to_owned(),
        message: error["message"]
            .as_str()
            .unwrap_or("OpenCode stopped with an error.")
            .to_owned(),
        status,
        limit,
    }
}

/// Keep only the scope and the deadline, never the raw provider response.
fn limit_of(error: &Value) -> Option<Limit> {
    let scope = kuvo_protocol::usage_limit::scope(error)?;
    let now = crate::turn_projection::now();
    let resets_at = error["limit"]["resetsAt"].as_u64()
        .or_else(|| now.checked_add(error["retryAfterMs"].as_u64().filter(|ms| *ms > 0)?))
        .or_else(|| kuvo_store::time_labels::resets_in(error["message"].as_str()?, now));
    Some(Limit { scope, resets_at, brief: false })
}

/// A message sent during the turn, where OpenCode gives it to the model.
pub(super) fn read(id: &str) -> TurnEvent {
    TurnEvent::Message { id: id.to_owned(), read: MessageRead::Now }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::LimitScope;
    use serde_json::json;

    fn names(events: &[TurnEvent]) -> Vec<String> {
        events
            .iter()
            .map(|event| match event {
                TurnEvent::StepStarted { .. } => "step".into(),
                TurnEvent::TextDelta {
                    kind: TextKind::Text,
                    delta,
                    ..
                } => format!("text {delta}"),
                TurnEvent::TextDelta { delta, .. } => format!("thinking {delta}"),
                TurnEvent::Tool { name, state, .. } => format!(
                    "{name} {}",
                    match state {
                        ToolState::Streaming(_) => "streaming",
                        ToolState::Running { .. } => "running",
                        ToolState::Completed { .. } => "completed",
                        ToolState::Failed { .. } => "failed",
                    }
                ),
                TurnEvent::StepEnded { finish, .. } => {
                    format!("ended {}", finish.as_deref().unwrap_or(""))
                }
                TurnEvent::Context { used, .. } => format!("context {}", used.unwrap_or(0)),
                TurnEvent::Titled(title) => format!("titled {title}"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_step_with_words_and_a_tool_is_told_as_it_went() {
        let mut turn = Projection::default();
        let step = json!({"assistantMessageID": "msg_1", "model": {"providerID": "standin", "id": "scripted", "variant": "default"}});
        let mut events = turn.on(Kind::of("session.step.started"), &step);
        events.extend(turn.on(Kind::of("session.step.started"), &step));
        events.extend(turn.on(
            Kind::of("session.text.delta"),
            &json!({"assistantMessageID": "msg_1", "ordinal": 0, "delta": "Hel"}),
        ));
        events.extend(turn.on(
            Kind::of("session.text.ended"),
            &json!({"assistantMessageID": "msg_1", "ordinal": 0, "text": "Hello."}),
        ));
        events.extend(turn.on(
            Kind::of("session.tool.input.started"),
            &json!({"assistantMessageID": "msg_1", "id": "call_1", "name": "shell"}),
        ));
        events.extend(turn.on(
            Kind::of("session.tool.called"),
            &json!({"assistantMessageID": "msg_1", "id": "call_1", "input": {"command": "ls"}}),
        ));
        events.extend(turn.on(Kind::of("session.tool.success"), &json!({"assistantMessageID": "msg_1", "id": "call_1", "content": [{"type": "text", "text": "a\n"}], "metadata": {"exit": 0}})));
        events.extend(turn.on(Kind::of("session.step.ended"), &json!({"assistantMessageID": "msg_1", "finish": "tool-calls", "cost": 0.5, "tokens": {"input": 100, "output": 10, "reasoning": 0, "cache": {"read": 5, "write": 0}}})));
        assert_eq!(
            names(&events),
            [
                "step",
                "text Hel",
                "text lo.",
                "shell streaming",
                "shell running",
                "shell completed",
                "context 115",
                "ended tool-calls"
            ]
        );
        let Some(TurnEvent::StepStarted { model: Some(model) }) = events.first() else {
            panic!()
        };
        assert_eq!(
            (
                model.provider.as_str(),
                model.id.as_str(),
                model.variant.as_deref()
            ),
            ("standin", "scripted", None)
        );
        let Some(TurnEvent::StepEnded {
            usage: Some(usage), ..
        }) = events.last()
        else {
            panic!()
        };
        assert_eq!(
            (usage.input, usage.output, usage.cache_read, usage.cost),
            (100, 10, 5, Some(0.5))
        );
    }

    #[test]
    fn provider_limits_reach_the_turn_even_when_the_status_alone_suggests_billing() {
        let failed = |error: Value| {
            let ended = Ended::read(&json!({"outcome":"failed","error": error})).unwrap();
            let Outcome::Failed(error) = ended.outcome(None) else { panic!() };
            error.reason()
        };
        for kind in ["provider.go-limit", "provider.chatgpt-limit", "provider.chatgpt-workspace-limit"] {
            let error = failed(json!({"type": kind, "status": 402, "retryAfterMs": 120_000}));
            assert_eq!(error["limit"]["scope"], "provider", "{kind}");
            assert!(error["limit"]["resetsAt"].is_u64());
        }
        let refusal = failed(json!({"type":"provider.unknown","status":402,"message":"Usage limit reached"}));
        assert_eq!(refusal["type"], kuvo_store::plan_refusal::KIND);
        assert!(refusal.get("limit").is_none());
        for error in [
            json!({"type":"provider.go-access","status":403}),
            json!({"type":"provider.auth","message":"Usage limit reached"}),
            json!({"type":"provider.unknown","message":"Service unavailable. Try again in 5 minutes."}),
            json!({"type":"provider.unknown","message":"Context limit reached"}),
        ] {
            assert!(failed(error).get("limit").is_none());
        }
        let generic = failed(json!({"type":"provider.unknown","status":429}));
        assert!(generic["limit"].is_object());
        let words = failed(json!({"type":"unknown","message":"Weekly usage limit exceeded"}));
        assert_eq!(words["limit"]["scope"], "provider");
    }

    #[test]
    fn a_tool_still_open_at_the_end_ends_with_its_turn_and_a_limit_is_its_failure() {
        let mut turn = Projection::default();
        turn.on(
            Kind::of("session.tool.called"),
            &json!({"id": "call_1", "name": "shell", "input": {}}),
        );
        turn.on(
            Kind::of("session.retry.scheduled"),
            &json!({"error": {"type": "provider.rate-limit", "message": "Slow down."}}),
        );
        assert_eq!(names(&turn.end(&Ended::Interrupted)), ["shell failed"]);
        let Outcome::Failed(error) =
            Ended::read(&json!({"outcome":"interrupted"}))
                .unwrap()
                .outcome(turn.limit.take())
        else {
            panic!("a limit's");
        };
        assert_eq!(
            error.limit.map(|limit| limit.scope),
            Some(LimitScope::Model)
        );
        assert!(matches!(
            Ended::read(&json!({"outcome":"interrupted"}))
                .unwrap()
                .outcome(None),
            Outcome::Interrupted
        ));
    }

    #[test]
    fn a_turn_taken_up_is_told_from_its_rows_and_goes_on_whole() {
        let rows = vec![
            json!({"id": "msg_old", "type": "user", "text": "Before."}),
            json!({"id": "msg_1", "type": "user", "text": "Run it."}),
            json!({"id": "msg_a1", "type": "assistant", "model": {"providerID": "standin", "id": "scripted"}, "time": {"created": 1, "completed": 2},
                "content": [{"type": "text", "text": "Running."}, {"type": "tool", "id": "call_1", "name": "shell",
                    "state": {"status": "completed", "input": {"command": "ls"}, "content": [{"type": "text", "text": "a\n"}]}}],
                "finish": "tool-calls", "cost": 0, "tokens": {"input": 100, "output": 10, "reasoning": 0, "cache": {"read": 0, "write": 0}}}),
            json!({"id": "msg_a2", "type": "assistant", "model": {"providerID": "standin", "id": "scripted"}, "time": {"created": 3},
                "content": [{"type": "tool", "id": "call_2", "name": "shell", "state": {"status": "running", "input": {"command": "sleep 4"}}},
                    {"type": "text", "text": "Half"}]}),
        ];
        let mut turn = Projection::default();
        let (events, ended) = turn.replay(&rows, "msg_1");
        assert!(ended.is_none());
        assert_eq!(
            names(&events),
            [
                "step",
                "text Running.",
                "shell completed",
                "context 110",
                "ended tool-calls",
                "step",
                "shell running",
                "text Half"
            ]
        );
        // (Its message under way goes on: what streams isn't told twice, the block is told whole.)
        let step = json!({"assistantMessageID": "msg_a2", "ordinal": 0});
        assert!(
            turn.on(Kind::StepStarted, &json!({"assistantMessageID": "msg_a2"}))
                .is_empty()
        );
        assert!(
            turn.on(
                Kind::TextDelta,
                &json!({"assistantMessageID": "msg_a2", "ordinal": 0, "delta": "f done."})
            )
            .is_empty()
        );
        let mut later = turn.on(Kind::ToolSucceeded, &json!({"assistantMessageID": "msg_a2", "id": "call_2", "content": [{"type": "text", "text": "slept"}]}));
        later.extend(turn.on(
            Kind::TextEnded,
            &json!({"ordinal": 0, "text": "Half done.", "assistantMessageID": "msg_a2"}),
        ));
        assert_eq!(names(&later), ["shell completed", "text  done."]);
        let _ = step;
        let idle = [
            rows.clone(),
            vec![json!({"id": "msg_i", "type": "idle", "outcome": "succeeded"})],
        ]
        .concat();
        assert!(matches!(
            Projection::default().replay(&idle, "msg_1").1,
            Some(Ended::Succeeded)
        ));
    }

    #[test]
    fn its_summary_clears_the_context_and_its_title_names_the_conversation() {
        let mut turn = Projection::default();
        let mut events = turn.on(
            Kind::of("session.compaction.started"),
            &json!({"reason": "manual"}),
        );
        events.extend(turn.on(
            Kind::of("session.compaction.ended"),
            &json!({"reason": "manual", "text": "Summary."}),
        ));
        events.extend(turn.on(
            Kind::of("session.renamed"),
            &json!({"title": "Scripted title"}),
        ));
        assert_eq!(
            names(&events),
            [
                "CompactionStarted",
                "ContextCleared",
                "CompactionEnded { succeeded: true }",
                "titled Scripted title"
            ]
        );
    }
}
