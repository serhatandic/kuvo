//! Translate Cursor SDK updates and results into Kuvo's shared [`TurnEvent`]s.

use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::{
    file_change::{file_change, patch_change},
    pictures::{picture_data, picture_file},
    session::{
        Limit, LimitScope, Outcome, TextKind, ToolOutput, ToolState, TurnError, TurnEvent,
        TurnResult, Usage,
    },
};

const OUTPUT_LIMIT: usize = 30_000;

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
}

impl Projection {
    pub fn started(&self) -> Vec<TurnEvent> {
        vec![TurnEvent::StepStarted { model: None }]
    }
    pub fn has_progress(&self) -> bool {
        self.saw_text || !self.output.is_empty() || !self.started_tools.is_empty()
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
            Some("shell-output-delta") => {
                let Some(id) = self.last_shell.clone() else {
                    return events;
                };
                let chunk = shell_chunk(&update["event"]);
                if chunk.is_empty() {
                    return events;
                }
                let clipped = tail_chars(
                    &format!(
                        "{}{chunk}",
                        self.output.get(&id).map(String::as_str).unwrap_or("")
                    ),
                    OUTPUT_LIMIT,
                );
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
                self.last_usage = Some(update["usage"].clone())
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
                "Cursor used {diff} more {} than it reports to Kuvo Code.",
                if diff == 1 { "tool" } else { "tools" }
            )));
        }
        let usage = self
            .last_usage
            .as_ref()
            .or_else(|| result.get("usage").filter(|u| u.is_object()))
            .map(parse_usage);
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
                error_words(err).unwrap_or_else(|| "Cursor stopped with an error.".into()),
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
                error_words(err).unwrap_or_else(|| "Cursor stopped with an error.".into()),
                err,
                model_id,
                now_ms,
            );
            if exited {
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
    }
}

pub fn classify_error(message: String, err: &Value, model_id: &str, now_ms: u64) -> TurnError {
    let status = err["status"].as_u64().and_then(|s| u16::try_from(s).ok());
    if let Some(limit) = limit_of(&message, err, now_ms) {
        return TurnError {
            kind: "limit".into(),
            message,
            status,
            limit: Some(limit),
        };
    }
    let message = if message
        .to_ascii_lowercase()
        .contains("cannot use this model")
    {
        format!(
            "Cursor can't run {} with your account. Pick another of its models.",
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
        "auth"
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

pub fn limit_of(message: &str, err: &Value, now_ms: u64) -> Option<Limit> {
    let code = err["code"]
        .as_str()
        .or_else(|| err["name"].as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let msg = message.to_ascii_lowercase();
    let hit = err["status"].as_u64() == Some(429)
        || [
            "resource_exhausted",
            "resource-exhausted",
            "rate_limit",
            "ratelimit",
        ]
        .iter()
        .any(|k| code.contains(k))
        || [
            "resource_exhausted",
            "resource exhausted",
            "usage limit reached",
            "usage limit exceeded",
            "quota exceeded",
            "rate limit exceeded",
            "too many requests",
        ]
        .iter()
        .any(|k| msg.contains(k));
    hit.then(|| Limit {
        scope: LimitScope::Provider,
        resets_at: resets_in(message, now_ms),
    })
}

pub fn resets_in(text: &str, now_ms: u64) -> Option<u64> {
    static OUTER: OnceLock<Regex> = OnceLock::new();
    static PART: OnceLock<Regex> = OnceLock::new();
    let outer = OUTER.get_or_init(|| Regex::new(r"(?i)(?:resets?|try again|available again)\s+in\s+((?:\d+(?:\.\d+)?\s*(?:days?|hours?|hrs?|minutes?|mins?|seconds?|secs?|[dhms])(?:[^a-z]|$)[\s,]*(?:and\s+)?)+)").unwrap());
    let part = PART.get_or_init(|| {
        Regex::new(
            r"(?i)(\d+(?:\.\d+)?)\s*(days?|hours?|hrs?|minutes?|mins?|seconds?|secs?|[dhms])",
        )
        .unwrap()
    });
    let matched = outer.captures(text)?.get(1)?.as_str();
    let mut total = 0.0_f64;
    for cap in part.captures_iter(matched) {
        let n: f64 = cap.get(1)?.as_str().parse().ok()?;
        let mult = match cap
            .get(2)?
            .as_str()
            .as_bytes()
            .first()?
            .to_ascii_lowercase()
        {
            b'd' => 86_400_000.0,
            b'h' => 3_600_000.0,
            b'm' => 60_000.0,
            b's' => 1_000.0,
            _ => 0.0,
        };
        total += n * mult;
    }
    (total > 0.0).then(|| now_ms.saturating_add(total.min(31.0 * 86_400_000.0) as u64))
}

pub fn kuvo_tool(call: &Value) -> (String, Value) {
    let a = &call["args"];
    match call["type"].as_str() {
        Some("shell") => ("shell".into(), json!({ "command": a["command"] })),
        Some("edit" | "delete") => ("edit".into(), json!({ "path": a["path"] })),
        Some("write") => (
            "write".into(),
            json!({ "path": a["path"], "content": a["fileText"] }),
        ),
        Some("read") => ("read".into(), json!({ "path": a["path"] })),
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
            format!(
                "{}_{}",
                str_of(&a["providerIdentifier"]),
                str_of(&a["toolName"])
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
            let out = tail_chars(
                &if parts.is_empty() {
                    streamed.unwrap_or("").to_owned()
                } else {
                    parts.join("\n")
                },
                OUTPUT_LIMIT,
            );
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
fn tail_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_owned()
    } else {
        s.chars().skip(n - max).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn rewrites_model_refusal() {
        let err = classify_error(
            "Cannot use this model on your plan".into(),
            &Value::Null,
            "composer-2",
            0,
        );
        assert_eq!(
            err.message,
            "Cursor can't run composer-2 with your account. Pick another of its models."
        );
    }
}
