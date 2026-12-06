//! What a turn's transcript writer tells as it writes, in the engine's words: each step as it
//! starts and ends, its words and thinking as they stream, each tool call as it goes, and the
//! notes, summaries and totals that come with them. A client applies these to what it shows
//! until its next read.

use crate::session::TextKind;
use serde_json::{Value, json};
use std::sync::Arc;

/// Where a turn tells what it writes, once it's written.
pub(crate) type Tell = Arc<dyn Fn(Told) + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    StepStarted {
        step: String,
        agent: String,
        model: Value,
        started: u64,
    },
    /// `row`: the step as written, its finish, cost, tokens and error read from it.
    StepEnded {
        step: String,
        row: Value,
    },
    /// The `ordinal`th block of words or thinking in `step`.
    Block {
        step: String,
        kind: TextKind,
        ordinal: usize,
        change: Block,
    },
    Tool {
        step: String,
        id: String,
        change: Tool,
    },
    /// A note from Kuvo in the conversation, not the agent's.
    Notice(String),
    /// The agent summarizing the conversation by itself.
    Compaction(Compaction),
    /// The conversation's totals, as its turn ends.
    Usage {
        cost: Value,
        tokens: Value,
    },
    /// What its agent says it ran on changed.
    Metadata,
    /// Its model failed and its agent tries again, with what it failed with.
    Retrying(Value),
    /// Its to-do list changed: a client reads it again (`plan` on the conversation's page).
    Plan,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Started,
    /// `at`: where it goes, the block's length before it in UTF-16 units, as clients count.
    Delta { delta: String, at: usize },
    Ended { text: String },
}

/// A tool call's changes, each with its state's fields as written.
#[derive(Clone, Debug, PartialEq)]
pub enum Tool {
    InputStarted { name: String },
    InputDelta { delta: String, at: usize },
    InputEnded { text: String },
    Called { input: Value },
    Progress { metadata: Value },
    /// (With its name and input too, as it was called: a listener that missed its start still
    /// knows what made what it gave back.)
    Succeeded { name: String, state: Value },
    Failed { name: String, state: Value },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Compaction {
    Started,
    Ended,
    Failed,
}

impl Told {
    /// A piece of words as they stream: what only a client showing them wants.
    pub fn is_delta(&self) -> bool {
        matches!(
            self,
            Self::Block { change: Block::Delta { .. }, .. }
                | Self::Tool { change: Tool::InputDelta { .. }, .. }
        )
    }

    /// Its kind and data (with `sessionID`), as the feed says it.
    pub fn words(&self, session: &str) -> (&'static str, Value) {
        let (kind, mut data) = match self {
            Self::StepStarted { step, agent, model, started } => (
                "session.step.started",
                json!({"assistantMessageID": step, "agent": agent, "model": model, "started": started}),
            ),
            Self::StepEnded { step, row } => {
                let finish = row["finish"].as_str().unwrap_or(if row.get("error").is_some() { "error" } else { "stop" });
                let mut data = json!({"assistantMessageID": step, "finish": finish});
                for key in ["cost", "tokens", "error"] {
                    if let Some(value) = row.get(key) {
                        data[key] = value.clone();
                    }
                }
                ("session.step.ended", data)
            }
            Self::Block { step, kind, ordinal, change } => {
                let text = *kind == TextKind::Text;
                let mut data = json!({"assistantMessageID": step, "ordinal": ordinal});
                let kind = match change {
                    Block::Started => if text { "session.text.started" } else { "session.reasoning.started" },
                    Block::Delta { delta, at } => {
                        data["delta"] = json!(delta);
                        data["at"] = json!(at);
                        if text { "session.text.delta" } else { "session.reasoning.delta" }
                    }
                    Block::Ended { text: words } => {
                        data["text"] = json!(words);
                        if text { "session.text.ended" } else { "session.reasoning.ended" }
                    }
                };
                (kind, data)
            }
            Self::Tool { step, id, change } => {
                let mut data = json!({"assistantMessageID": step, "id": id});
                let kind = match change {
                    Tool::InputStarted { name } => {
                        data["name"] = json!(name);
                        "session.tool.input.started"
                    }
                    Tool::InputDelta { delta, at } => {
                        data["delta"] = json!(delta);
                        data["at"] = json!(at);
                        "session.tool.input.delta"
                    }
                    Tool::InputEnded { text } => {
                        data["text"] = json!(text);
                        "session.tool.input.ended"
                    }
                    Tool::Called { input } => {
                        data["input"] = input.clone();
                        "session.tool.called"
                    }
                    Tool::Progress { metadata } => {
                        data["metadata"] = metadata.clone();
                        "session.tool.progress"
                    }
                    Tool::Succeeded { name, state } => {
                        data["name"] = json!(name);
                        copy(&mut data, state, &["input", "content", "metadata"]);
                        "session.tool.success"
                    }
                    Tool::Failed { name, state } => {
                        data["name"] = json!(name);
                        copy(&mut data, state, &["input", "error", "content", "metadata"]);
                        "session.tool.failed"
                    }
                };
                (kind, data)
            }
            Self::Notice(text) => (
                "session.synthetic",
                json!({"text": text, "metadata": {"kuvo": {"notice": true}}}),
            ),
            Self::Compaction(Compaction::Started) => ("session.compaction.started", json!({"reason": "auto"})),
            Self::Compaction(Compaction::Ended) => ("session.compaction.ended", json!({})),
            Self::Compaction(Compaction::Failed) => ("session.compaction.failed", json!({})),
            Self::Usage { cost, tokens } => ("session.usage.updated", json!({"cost": cost, "tokens": tokens})),
            Self::Metadata => ("session.metadata.updated", json!({})),
            Self::Retrying(error) => ("session.retry.scheduled", json!({"error": error})),
            Self::Plan => ("session.plan.updated", json!({})),
        };
        data["sessionID"] = json!(session);
        (kind, data)
    }
}

fn copy(data: &mut Value, from: &Value, keys: &[&str]) {
    for key in keys {
        if let Some(value) = from.get(*key) {
            data[*key] = value.clone();
        }
    }
}

/// A string's length as clients count it (JavaScript's, in UTF-16 units).
pub(crate) fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// What changed in a tool call's row from `before` (none for a new one) to `after`, in order.
pub(crate) fn tool_changes(before: Option<&Value>, after: &Value) -> Vec<Tool> {
    let status = |row: &Value| row["state"]["status"].as_str().map(str::to_owned);
    let (was, name) = (before.and_then(status), after["name"].as_str().unwrap_or_default());
    let state = &after["state"];
    let mut changes = Vec::new();
    if before.is_none_or(|before| before["name"] != after["name"]) {
        changes.push(Tool::InputStarted { name: name.to_owned() });
    }
    // (A new one is as if its input had been streaming, empty.)
    let was = was.as_deref().unwrap_or("streaming");
    if matches!(was, "completed" | "error") {
        return changes;
    }
    let had = before.map_or(&Value::Null, |before| &before["state"]["input"]);
    let streamed = || {
        let input = state["input"].clone();
        [Tool::InputEnded { text: input.to_string() }, Tool::Called { input }]
    };
    match status(after).as_deref() {
        Some("streaming") => {
            let (had, now) = (had.as_str().unwrap_or_default(), state["input"].as_str().unwrap_or_default());
            if let Some(delta) = now.strip_prefix(had).filter(|delta| !delta.is_empty()) {
                changes.push(Tool::InputDelta { delta: delta.to_owned(), at: units(had) });
            }
        }
        Some("running") if was == "streaming" => changes.extend(streamed()),
        Some("running") => {
            let metadata = state.get("metadata").cloned().unwrap_or_else(|| json!({}));
            if before.is_some_and(|before| before["state"].get("metadata") != state.get("metadata")) {
                changes.push(Tool::Progress { metadata });
            }
        }
        Some("completed") => {
            if was == "streaming" {
                changes.extend(streamed());
            }
            changes.push(Tool::Succeeded { name: name.to_owned(), state: state.clone() });
        }
        Some("error") => changes.push(Tool::Failed { name: name.to_owned(), state: state.clone() }),
        _ => {}
    }
    changes
}
