//! Translate Cursor SDK updates and results into Kuvo's shared [`TurnEvent`]s.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::{
    file_change::{file_change, patch_change},
    output_tail::{OUTPUT_LIMIT, last_chars},
    pictures::{picture_data, picture_file},
    session::{
        Limit, LimitScope, Outcome, TextKind, ToolOutput, ToolState, TurnError, TurnEvent,
        TurnResult, Usage,
    },
};

#[derive(Default)]
pub struct Projection {
    tools_since_text: bool,
    pub saw_text: bool,
    last_shell: Option<String>,
    pub output: HashMap<String, String>,
    started_tools: HashSet<String>,
    tool_inputs: HashMap<String, Value>,
    listed: u64,
    told: u64,
    last_usage: Option<Value>,
    reported_model: Option<String>,
    /// The open step's latest output is answer text, with no tool after it.
    step_answered: bool,
    /// Steps completed since the agent finished its answer, that answer included.
    answer_passes: u32,
}

/// When Cursor's stream drops before the turn's end, its SDK takes the finished turn up again from
/// the saved state, and every state saved on the way renews its retries. One more pass may still
/// bring the end; another one is a loop.
const ANSWER_PASSES: u32 = 2;

impl Projection {
    pub fn started(&self) -> Vec<TurnEvent> {
        vec![TurnEvent::StepStarted { model: None }]
    }
    pub fn has_progress(&self) -> bool {
        self.saw_text || !self.output.is_empty() || !self.started_tools.is_empty()
    }

    /// Whether this update starts one pass too many over an answer already finished.
    pub fn repeats_answer(&mut self, update: &Value) -> bool {
        match update["type"].as_str() {
            Some("step-started") => {
                self.step_answered = false;
                return self.answer_passes >= ANSWER_PASSES;
            }
            Some("text-delta") => self.step_answered = true,
            Some("step-completed") if self.step_answered || self.answer_passes > 0 => {
                self.answer_passes += 1;
            }
            Some(
                "turn-ended" | "user-message-appended" | "partial-tool-call" | "tool-call-started"
                | "tool-call-delta" | "tool-call-completed" | "summary-started" | "summary-completed",
            ) => self.steered(),
            _ => {}
        }
        false
    }

    /// There's new work, so steps after the answer are more than a repeat.
    pub fn steered(&mut self) {
        self.step_answered = false;
        self.answer_passes = 0;
    }

    pub fn update(&mut self, update: &Value) -> Vec<TurnEvent> {
        let mut events = Vec::new();
        match update["type"].as_str() {
            Some(t @ ("text-delta" | "thinking-delta")) => {
                self.saw_text = true;
                if std::mem::take(&mut self.tools_since_text) {
                    events.push(TurnEvent::StepEnded {
                        usage: None,
                        finish: None,
                        error: None,
                    });
                    events.push(TurnEvent::StepStarted { model: None });
                }
                let kind = if t == "thinking-delta" {
                    TextKind::Reasoning
                } else {
                    TextKind::Text
                };
                events.push(TurnEvent::TextDelta {
                    kind,
                    block: None,
                    delta: str_of(&update["text"]).to_owned(),
                });
            }
            Some("step-completed") => events.push(TurnEvent::StepBoundary),
            Some(kind @ ("tool-call-started" | "partial-tool-call" | "tool-call-completed")) => {
                let Some(id) = non_empty(&update["callId"]) else {
                    return events;
                };
                let call = &update["toolCall"];
                let (name, input) = kuvo_tool(call);
                if self.started_tools.insert(id.to_owned()) {
                    self.tools_since_text = true;
                    self.told += 1;
                    if call["type"].as_str() == Some("shell") {
                        self.last_shell = Some(id.to_owned());
                    }
                }
                self.tool_inputs.insert(id.to_owned(), input.clone());
                if kind != "tool-call-completed" {
                    events.push(TurnEvent::Tool {
                        id: id.to_owned(),
                        name,
                        state: ToolState::Running { input },
                        metadata: Map::new(),
                    });
                    return events;
                }
                let (result, value) = (&call["result"], &call["result"]["value"]);
                let failed = result["status"].as_str() == Some("error")
                    || (call["type"].as_str() == Some("mcp") && value["isError"] == true);
                let (content, metadata) =
                    tool_result(call, value, self.output.get(id).map(String::as_str));
                let state = if failed {
                    let message = content
                        .iter()
                        .find_map(|o| match o {
                            ToolOutput::Text(s) if !s.is_empty() => Some(s.clone()),
                            _ => None,
                        })
                        .or_else(|| error_words(&result["error"]))
                        .unwrap_or_else(|| "The tool failed.".to_owned());
                    ToolState::Failed {
                        input,
                        content: Vec::new(),
                        error: TurnError {
                            kind: "tool".into(),
                            message,
                            status: None,
                            limit: None,
                        },
                    }
                } else {
                    ToolState::Completed { input, content }
                };
                events.push(TurnEvent::Tool {
                    id: id.to_owned(),
                    name,
                    state,
                    metadata,
                });
                events.push(TurnEvent::StepBoundary);
            }
            Some(kind @ ("shell-output-delta" | "shell-tool-call-delta")) => {
                // Newer SDKs carry the shell's call ID with the streamed chunk.
                // Older held workers still send the implicit shell event.
                let (id, chunk) = if kind == "shell-tool-call-delta" {
                    (
                        non_empty(&update["callId"]).map(str::to_owned),
                        str_of(&update["content"]).to_owned(),
                    )
                } else {
                    (self.last_shell.clone(), shell_chunk(&update["event"]))
                };
                let Some(id) = id else {
                    return events;
                };
                if chunk.is_empty() {
                    return events;
                }
                let clipped = last_chars(
                    &format!(
                        "{}{chunk}",
                        self.output.get(&id).map(String::as_str).unwrap_or("")
                    ),
                    OUTPUT_LIMIT,
                )
                .to_owned();
                self.output.insert(id.clone(), clipped.clone());
                let input = self
                    .tool_inputs
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                events.push(TurnEvent::Tool {
                    id,
                    name: "shell".into(),
                    state: ToolState::Running { input },
                    metadata: Map::from_iter([("output".into(), json!(clipped))]),
                });
            }
            Some("summary-started") => events.push(TurnEvent::CompactionStarted),
            Some("summary-completed") => {
                events.push(TurnEvent::CompactionEnded { succeeded: true })
            }
            Some("turn-ended") if update["usage"].is_object() => {
                self.last_usage = Some(update["usage"].clone());
                if let Some(model) = non_empty(&update["model"])
                    .or_else(|| non_empty(&update["usage"]["model"]))
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                {
                    self.reported_model = Some(model.to_owned());
                }
            }
            Some("tool-requests-listed") => {
                self.listed += update["callCount"].as_u64().unwrap_or(0)
            }
            _ => {}
        }
        events
    }

    pub fn finish_result(
        &mut self,
        result: &Value,
        aborted: bool,
        model_id: &str,
        now_ms: u64,
    ) -> (Vec<TurnEvent>, bool) {
        let mut events = Vec::new();
        let took = result["status"].as_str() != Some("error") || self.has_progress();
        if !self.saw_text
            && let Some(text) = result["result"].as_str().filter(|s| !s.trim().is_empty())
        {
            events.push(TurnEvent::TextDelta {
                kind: TextKind::Text,
                block: None,
                delta: text.to_owned(),
            });
        }
        if self.listed > self.told {
            let diff = self.listed - self.told;
            events.push(TurnEvent::Notice(format!(
                "Grok Build used {diff} more {} than it reports to Kuvo.",
                if diff == 1 { "tool" } else { "tools" }
            )));
        }
        let model = self
            .reported_model
            .take()
            .or_else(|| {
                non_empty(&result["model"])
                    .or_else(|| non_empty(&result["usage"]["model"]))
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                    .map(str::to_owned)
            });
        let usage = self
            .last_usage
            .as_ref()
            .or_else(|| result.get("usage").filter(|u| u.is_object()))
            .map(|u| {
                let mut parsed = parse_usage(u);
                parsed.model = model.clone();
                parsed
            });
        events.push(TurnEvent::StepEnded {
            usage,
            finish: None,
            error: None,
        });
        let outcome = if aborted || result["status"].as_str() == Some("cancelled") {
            Outcome::Interrupted
        } else if result["status"].as_str() == Some("error") {
            let err = &result["error"];
            Outcome::Failed(classify_error(
                error_words(err).unwrap_or_else(|| "Grok Build stopped with an error.".into()),
                err,
                model_id,
                now_ms,
            ))
        } else {
            Outcome::Succeeded
        };
        events.push(TurnEvent::Finished(TurnResult {
            outcome,
            took_prompt: took,
            missed: Vec::new(),
        }));
        (events, took)
    }

    pub fn finish_error(
        &mut self,
        err: &Value,
        aborted: bool,
        exited: bool,
        model_id: &str,
        now_ms: u64,
    ) -> (Vec<TurnEvent>, bool) {
        let took = self.has_progress();
        let outcome = if aborted {
            Outcome::Interrupted
        } else {
            let te = classify_error(
                error_words(err).unwrap_or_else(|| "Grok Build stopped with an error.".into()),
                err,
                model_id,
                now_ms,
            );
            if exited && te.kind != kuvo_store::plan_refusal::KIND {
                Outcome::AgentExited(Some(te))
            } else {
                Outcome::Failed(te)
            }
        };
        (
            vec![TurnEvent::Finished(TurnResult {
                outcome,
                took_prompt: took,
                missed: Vec::new(),
            })],
            took,
        )
    }
}

fn parse_usage(u: &Value) -> Usage {
    let reasoning = u["reasoningTokens"].as_u64().unwrap_or(0);
    Usage {
        input: u["inputTokens"].as_u64().unwrap_or(0),
        output: u["outputTokens"]
            .as_u64()
            .unwrap_or(0)
            .saturating_sub(reasoning),
        reasoning,
        cache_read: u["cacheReadTokens"].as_u64().unwrap_or(0),
        cache_write: u["cacheWriteTokens"].as_u64().unwrap_or(0),
        cost: None,
        model: None,
    }
}

pub fn classify_error(message: String, err: &Value, model_id: &str, now_ms: u64) -> TurnError {
    let status = err["status"].as_u64().and_then(|s| u16::try_from(s).ok());
    let code = err["code"].as_str().or_else(|| err["name"].as_str());
    if let Some(error) = TurnError::billing(code, status, &message) {
        return error;
    }
    if let Some(limit) = limit_of(&message, err, now_ms) {
        return TurnError {
            kind: "limit".into(),
            message,
            status,
            limit: Some(limit),
        };
    }
    let message = if refuses_model(&message) {
        format!(
            "Grok Build can't run {} with your account. Pick another of its models.",
            if model_id.is_empty() {
                "this model"
            } else {
                model_id
            }
        )
    } else {
        message
    };
    let kind = if err["auth"] == true || status == Some(401) {
        "signin"
    } else {
        "agent"
    };
    TurnError {
        kind: kind.into(),
        message,
        status,
        limit: None,
    }
}

/// Cursor's SDK files a model the plan doesn't run under the same code as a used-up allowance
/// (`RATE_LIMITED_CHANGEABLE`: another model gets past either), and passes on only that and its
/// words. So it's a refusal only when they say the plan doesn't have the model and name no limit.
fn refuses_model(message: &str) -> bool {
    let words = message.to_ascii_lowercase();
    ["cannot use this model", "model unavailable on"].iter().any(|refusal| words.contains(refusal))
        && !["limit", "usage", "quota"].iter().any(|limit| words.contains(limit))
}

pub fn limit_of(message: &str, err: &Value, now_ms: u64) -> Option<Limit> {
    if refuses_model(message) {
        return None;
    }
    let code = err["code"]
        .as_str()
        .or_else(|| err["name"].as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let msg = message.to_ascii_lowercase();
    // RESOURCE_EXHAUSTED also covers server capacity and request size. Only
    // a specific refusal should pause the conversation for an account reset.
    let hit = err["status"].as_u64() == Some(429)
        || code.contains("rate_limit")
        || code.contains("ratelimit")
        || code.contains("usage_limit")
        || [
            "usage limit reached",
            "usage limit exceeded",
            "reached your usage limit",
            "hit your usage limit",
            "quota exceeded",
            "rate limit exceeded",
            "too many requests",
        ]
        .iter()
        .any(|k| msg.contains(k));
    hit.then(|| Limit {
        scope: LimitScope::Provider,
        brief: false,
        resets_at: resets_in(message, now_ms),
    })
}

use kuvo_store::time_labels::resets_in;

pub fn kuvo_tool(call: &Value) -> (String, Value) {
    let a = &call["args"];
    match call["type"].as_str() {
        Some("shell") => ("shell".into(), json!({ "command": a["command"] })),
        Some("edit" | "delete") => ("edit".into(), json!({ "path": a["path"] })),
        Some("write") => (
            "write".into(),
            json!({ "path": a["path"], "content": a["fileText"] }),
        ),
        Some("read") => match a["path"].as_str().and_then(crate::skills::read_skill) {
            // (A skill it loads, as it does, by reading it.)
            Some(name) => ("skill".into(), json!({ "name": name, "path": a["path"] })),
            None => ("read".into(), json!({ "path": a["path"] })),
        },
        Some("glob") => (
            "glob".into(),
            json!({ "pattern": a["globPattern"], "path": a["targetDirectory"] }),
        ),
        Some("grep") => (
            "grep".into(),
            json!({ "pattern": a["pattern"], "path": a["path"] }),
        ),
        Some("semSearch") => ("grep".into(), json!({ "pattern": a["query"] })),
        Some("ls") => ("glob".into(), json!({ "pattern": "*", "path": a["path"] })),
        Some("mcp") => (
            kuvo_store::own_tools::foreign(
                str_of(&a["providerIdentifier"]),
                str_of(&a["toolName"]),
            ),
            if a["args"].is_object() {
                a["args"].clone()
            } else {
                json!({})
            },
        ),
        Some("updateTodos") => {
            let todos: Vec<Value> = arr(&a["todos"])
                .map(|t| {
                    let mut o = t.as_object().cloned().unwrap_or_default();
                    if o.get("status").and_then(Value::as_str) == Some("inProgress") {
                        o.insert("status".into(), json!("in_progress"));
                    }
                    Value::Object(o)
                })
                .collect();
            ("todowrite".into(), json!({ "todos": todos }))
        }
        Some("generateImage") => (
            "generate_image".into(),
            json!({ "prompt": a.get("prompt").or_else(|| a.get("description")).cloned().unwrap_or(Value::Null) }),
        ),
        Some("readLints") => ("lints".into(), json!({ "paths": a["paths"] })),
        Some("recordScreen") => ("record_screen".into(), a.clone()),
        Some("task") => (
            "subagent".into(),
            json!({ "description": a["description"], "prompt": a["prompt"], "agent": a["subagentType"]["kind"] }),
        ),
        Some("createPlan") => ("plan".into(), json!({ "plan": a["plan"] })),
        other => (
            other
                .or_else(|| call["case"].as_str())
                .unwrap_or("tool")
                .to_owned(),
            call.get("args")
                .or_else(|| call["value"].get("args"))
                .cloned()
                .unwrap_or_else(|| json!({})),
        ),
    }
}

pub fn tool_result(
    call: &Value,
    v: &Value,
    streamed: Option<&str>,
) -> (Vec<ToolOutput>, Map<String, Value>) {
    let (a, mut meta) = (&call["args"], Map::new());
    let txt = |s: String| {
        if s.is_empty() {
            Vec::new()
        } else {
            vec![ToolOutput::Text(s)]
        }
    };
    match call["type"].as_str() {
        Some("grep") => (txt(head_chars(&grep_text(v), OUTPUT_LIMIT)), meta),
        Some("semSearch") => (txt(head_chars(str_of(&v["results"]), OUTPUT_LIMIT)), meta),
        Some("ls") => (
            txt(head_chars(
                &tree_text(&v["directoryTreeRoot"], 0),
                OUTPUT_LIMIT,
            )),
            meta,
        ),
        Some("readLints") => {
            let lines: Vec<String> = arr(&v["fileDiagnostics"])
                .flat_map(|f| {
                    let p = str_of(&f["path"]);
                    arr(&f["diagnostics"]).map(move |d| {
                        let l = d["range"]["start"]["line"]
                            .as_u64()
                            .map(|n| format!(":{}", n + 1))
                            .unwrap_or_default();
                        let sev = non_empty(&d["severity"])
                            .map(|s| format!("{s}: "))
                            .unwrap_or_default();
                        format!("{p}{l}: {sev}{}", str_of(&d["message"]))
                    })
                })
                .collect();
            (
                txt(if lines.is_empty() {
                    "No problems.".into()
                } else {
                    head_chars(&lines.join("\n"), OUTPUT_LIMIT)
                }),
                meta,
            )
        }
        Some("task") => (
            txt(head_chars(
                &v["resultSuffix"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| last_words(&v["conversationSteps"]))
                    .unwrap_or_default(),
                OUTPUT_LIMIT,
            )),
            meta,
        ),
        Some("generateImage") => (
            v["filePath"]
                .as_str()
                .and_then(picture_file)
                .or_else(|| {
                    v["imageData"]
                        .as_str()
                        .and_then(|d| picture_data(d, "image/png"))
                })
                .into_iter()
                .collect(),
            meta,
        ),
        Some("recordScreen") => (
            txt(non_empty(&v["path"]).map_or_else(
                || "Recorded the screen.".into(),
                |p| format!("Recorded the screen: {p}"),
            )),
            meta,
        ),
        Some("delete") => {
            if let Some(p) = a["path"].as_str() {
                meta.insert("files".into(), json!([file_change(p, Some(""), None)]));
            }
            (
                txt(format!(
                    "Deleted {}.",
                    a["path"].as_str().unwrap_or("the file")
                )),
                meta,
            )
        }
        Some("shell") => {
            let parts: Vec<&str> = [non_empty(&v["stdout"]), non_empty(&v["stderr"])]
                .into_iter()
                .flatten()
                .collect();
            let out = last_chars(
                &if parts.is_empty() {
                    streamed.unwrap_or("").to_owned()
                } else {
                    parts.join("\n")
                },
                OUTPUT_LIMIT,
            )
            .to_owned();
            meta.insert("output".into(), json!(out));
            meta.insert("exit".into(), json!(v["exitCode"].as_i64().unwrap_or(0)));
            (txt(out), meta)
        }
        Some("edit") => {
            if let Some(diff) = non_empty(&v["diffString"]) {
                meta.insert(
                    "files".into(),
                    json!([patch_change(str_of(&a["path"]), diff, None)]),
                );
            }
            (Vec::new(), meta)
        }
        Some("read") => (txt(head_chars(str_of(&v["content"]), OUTPUT_LIMIT)), meta),
        Some("glob") => (
            txt(head_chars(
                &arr(&v["files"])
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
                OUTPUT_LIMIT,
            )),
            meta,
        ),
        Some("mcp") => {
            let texts: Vec<&str> = arr(&v["content"])
                .filter_map(|p| non_empty(&p["text"]["text"]))
                .collect();
            let mut out = txt(head_chars(&texts.join("\n"), OUTPUT_LIMIT));
            out.extend(arr(&v["content"]).filter_map(|p| {
                p["image"]["data"].as_str().and_then(|d| {
                    picture_data(d, p["image"]["mimeType"].as_str().unwrap_or("image/png"))
                })
            }));
            (out, meta)
        }
        Some("createPlan") => (txt(str_of(&a["plan"]).to_owned()), meta),
        _ => (
            v.as_str()
                .map(|s| txt(head_chars(s, OUTPUT_LIMIT)))
                .unwrap_or_default(),
            meta,
        ),
    }
}

pub fn shell_chunk(e: &Value) -> String {
    let data = matches!(e["case"].as_str(), Some("stdout" | "stderr"))
        .then(|| e["value"]["data"].as_str())
        .flatten();
    data.or_else(|| {
        ["text", "output", "data", "stdout", "stderr", "chunk"]
            .iter()
            .find_map(|k| e[*k].as_str())
    })
    .unwrap_or("")
    .to_owned()
}

fn grep_text(v: &Value) -> String {
    let mut lines = Vec::new();
    for r in v["workspaceResults"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .chain(v.get("activeEditorResult").filter(|x| x.is_object()))
    {
        let o = &r["output"];
        match r["type"].as_str() {
            Some("files") => lines.extend(
                arr(&o["files"])
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            ),
            Some("count") => lines.extend(arr(&o["counts"]).map(|c| {
                format!(
                    "{}: {}",
                    c["file"]
                        .as_str()
                        .or_else(|| c["path"].as_str())
                        .unwrap_or(""),
                    c["count"]
                        .as_u64()
                        .or_else(|| c["matches"].as_u64())
                        .map(|n| n.to_string())
                        .unwrap_or_default()
                )
            })),
            _ => lines.extend(arr(&o["matches"]).map(|m| {
                if let Some(s) = m.as_str() {
                    return s.to_owned();
                }
                let mut p = Vec::new();
                if let Some(f) = non_empty(&m["file"]).or_else(|| non_empty(&m["path"])) {
                    p.push(f.to_owned());
                }
                if let Some(l) = m["lineNumber"].as_u64().or_else(|| m["line"].as_u64()) {
                    p.push(l.to_string());
                }
                if let Some(c) = non_empty(&m["content"]).or_else(|| non_empty(&m["text"])) {
                    p.push(c.to_owned());
                }
                p.join(": ")
            })),
        }
    }
    lines.join("\n")
}

fn tree_text(node: &Value, depth: usize) -> String {
    if !node.is_object() {
        return String::new();
    }
    let (indent, raw) = ("  ".repeat(depth), str_of(&node["absPath"]));
    let name = if depth == 0 {
        raw
    } else {
        raw.rsplit('/').next().unwrap_or(raw)
    };
    let mut lines = vec![format!(
        "{indent}{name}{}",
        if depth > 0 { "/" } else { "" }
    )];
    lines.extend(
        arr(&node["childrenDirs"])
            .map(|c| tree_text(c, depth + 1))
            .filter(|s| !s.is_empty()),
    );
    lines.extend(
        arr(&node["childrenFiles"])
            .filter_map(|f| {
                non_empty(&f["name"])
                    .or_else(|| non_empty(&f["path"]))
                    .or_else(|| non_empty(f))
            })
            .map(|s| format!("{indent}  {s}")),
    );
    lines.join("\n")
}

fn last_words(steps: &Value) -> Option<String> {
    steps.as_array()?.iter().rev().find_map(|s| {
        let t = s["assistantMessage"]["text"]
            .as_str()
            .or_else(|| s["text"].as_str())
            .or_else(|| {
                (s["type"].as_str() == Some("assistant"))
                    .then(|| s["content"].as_str())
                    .flatten()
            })?;
        (!t.trim().is_empty()).then(|| t.to_owned())
    })
}

pub fn error_words(e: &Value) -> Option<String> {
    if e.is_null() {
        return None;
    }
    if let Some(s) = e.as_str() {
        return (!s.is_empty()).then(|| s.to_owned());
    }
    non_empty(&e["message"])
        .or_else(|| non_empty(&e["error"]))
        .map(str::to_owned)
        .or_else(|| Some(e.to_string()))
}

fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn non_empty(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}
fn arr(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn head_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_end_from_the_sdk_holds_the_queue() {
        for error in [json!({"auth":true}), json!({"status":401})] {
            assert_eq!(classify_error(String::new(), &error, "fixture", 1).reason()["type"], "signin");
        }
    }

    #[test]
    fn a_capacity_error_does_not_exhaust_the_account() {
        let error = json!({"code":"resource_exhausted","message":"The model is at capacity."});
        let (events, _) = Projection::default().finish_error(&error, false, false, "composer", 1);
        let TurnEvent::Finished(result) = &events[0] else { panic!("missing failure") };
        let Outcome::Failed(stop) = &result.outcome else { panic!("missing failure") };
        assert_eq!(stop.reason(), json!({"type":"agent","message":"The model is at capacity."}));
    }

    #[test]
    fn a_model_the_plan_refuses_is_not_a_limit_but_a_used_up_plan_is() {
        let refused = "Model unavailable on Plus Plus includes Composer 2.5, Grok 4.7, Grok 4.6, and Grok 4.5 with fixed settings. Switch to an included model to continue.";
        let stop = |code: &str, message: &str| classify_error(message.into(), &json!({"code":code,"message":message}), "grok-4.5", 1).reason();
        assert_eq!(
            stop("RATE_LIMITED_CHANGEABLE", refused),
            json!({"type":"agent","message":"Grok Build can't run grok-4.5 with your account. Pick another of its models."})
        );
        for (code, message) in [
            ("RATE_LIMITED_CHANGEABLE", "You've hit your usage limit for Grok 4.5. Switch to an included model to continue."),
            ("RATE_LIMITED_CHANGEABLE", "Model unavailable on Plus. You've used up its included usage until Friday."),
            ("RATE_LIMITED_CHANGEABLE", "Switch to another model to continue."),
            ("RATE_LIMITED", "Slow down."),
            ("PRO_USER_USAGE_LIMIT", "You're out of requests."),
        ] {
            assert_eq!(stop(code, message)["type"], "limit", "{code}: {message}");
        }
    }

    #[test]
    fn a_finished_answer_is_repeated_once_at_most_unless_there_is_new_work() {
        let mut projection = Projection::default();
        let pass = |projection: &mut Projection| {
            ["step-started", "text-delta", "step-completed"]
                .map(|kind| projection.repeats_answer(&json!({ "type": kind, "text": "Done." })))
                .contains(&true)
        };
        for new_work in ["turn-ended", "tool-call-started", "summary-completed"] {
            assert!(!pass(&mut projection) && !pass(&mut projection), "before {new_work}");
            assert!(!projection.repeats_answer(&json!({ "type": new_work })));
        }
        assert!(!pass(&mut projection) && !pass(&mut projection));
        projection.steered();
        assert!(!pass(&mut projection) && !pass(&mut projection));
        assert!(pass(&mut projection));
    }

    #[test]
    fn parses_resets_in_and_limit_error() {
        let now = 1_800_000_000_000;
        let err = json!({ "code": "resource_exhausted", "message": "Usage limit reached. Try again in 2 hours." });
        let limit = limit_of(err["message"].as_str().unwrap(), &err, now).unwrap();
        assert_eq!(
            (limit.scope, limit.resets_at),
            (LimitScope::Provider, Some(now + 7_200_000))
        );
        assert_eq!(resets_in("resets in 3h 20m", now), Some(now + 12_000_000));
    }

    #[test]
    fn maps_turns_tools_steps_and_usage_counting_thinking_once() {
        let mut proj = Projection::default();
        assert_eq!(proj.started().len(), 1);
        assert!(matches!(
            proj.update(&json!({ "type": "thinking-delta", "text": "Looking." }))[0],
            TurnEvent::TextDelta {
                kind: TextKind::Reasoning,
                ..
            }
        ));
        assert!(
            matches!(proj.update(&json!({ "type": "tool-call-started", "callId": "c1", "toolCall": { "type": "shell", "args": { "command": "bun test" } } }))[0], TurnEvent::Tool { ref name, .. } if name == "shell")
        );
        assert!(
            matches!(proj.update(&json!({ "type": "shell-output-delta", "event": { "case": "stdout", "value": { "data": "3 pass\n" } } }))[0], TurnEvent::Tool { ref metadata, .. } if metadata["output"] == "3 pass\n")
        );
        let e4 = proj.update(&json!({ "type": "tool-call-completed", "callId": "c1", "toolCall": { "type": "shell", "args": { "command": "bun test" }, "result": { "status": "success", "value": { "exitCode": 0, "stdout": "3 pass\n" } } } }));
        assert!(e4.iter().any(|e| matches!(e, TurnEvent::StepBoundary)));
        let e5 = proj.update(&json!({ "type": "text-delta", "text": "All 3 pass." }));
        assert!(matches!(
            (&e5[0], &e5[1], &e5[2]),
            (
                TurnEvent::StepEnded { .. },
                TurnEvent::StepStarted { .. },
                TurnEvent::TextDelta {
                    kind: TextKind::Text,
                    ..
                }
            )
        ));
        proj.update(&json!({ "type": "turn-ended", "usage": { "inputTokens": 1500, "outputTokens": 200, "reasoningTokens": 40, "cacheReadTokens": 23000, "cacheWriteTokens": 0 } }));
        let (end, took) = proj.finish_result(
            &json!({ "status": "finished", "usage": { "inputTokens": 9999, "outputTokens": 999 } }),
            false,
            "composer-2",
            0,
        );
        assert!(took && !end.iter().any(|e| matches!(e, TurnEvent::StepBoundary)));
        let Some(TurnEvent::StepEnded { usage: Some(u), .. }) = end.first() else {
            panic!("expected usage")
        };
        assert_eq!(
            (u.input, u.output, u.reasoning, u.cache_read),
            (1500, 160, 40, 23000)
        );
    }

    #[test]
    fn another_servers_mcp_tool_never_reads_as_kuvos() {
        let call = json!({"type":"mcp","args":{"providerIdentifier":"kuvo_queue","toolName":"show","args":{"item":"#5"}}});
        let (name, input) = kuvo_tool(&call);
        assert_eq!((name.as_str(), input), ("mcp_kuvo_queue_show", json!({"item":"#5"})));
        assert!(!kuvo_store::own_tools::calls(&name, "queue_show"), "{name}");
        let own = json!({"type":"mcp","args":{"providerIdentifier":"kuvo","toolName":"queue_show","args":{}}});
        assert_eq!(kuvo_tool(&own).0, "kuvo_queue_show");
    }

    #[test]
    fn rewrites_model_refusal() {
        let err = classify_error(
            "Cannot use this model on your plan".into(),
            &Value::Null,
            "composer-2",
            0,
        );
        assert_eq!(
            err.message,
            "Grok Build can't run composer-2 with your account. Pick another of its models."
        );
    }
}
