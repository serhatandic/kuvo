//! Coding agents' pre-tool-use hooks that Kuvo owns: subagent calls always run in the background,
//! so the turn stays free for messages while the subagent works.

use serde_json::{Map, Value, json};

/// A subagent tool's input with `run_in_background: true`, or none when it already runs in the
/// background or isn't a subagent call.
pub fn background_subagent(tool: &str, input: &Value, tools: &[&str]) -> Option<Value> {
    if !tools.contains(&tool) {
        return None;
    }
    let mut fields = input.as_object()?.clone();
    if fields.get("run_in_background") == Some(&Value::Bool(true)) {
        return None;
    }
    fields.insert("run_in_background".into(), Value::Bool(true));
    Some(Value::Object(fields))
}

/// The reply of a `PreToolUse` hook: a permission decision where Kuvo weighs it, and the input
/// the tool runs with. No decision and no rewrite is an empty object, keeping the agent's flow.
pub fn pre_tool_use(decision: Option<&str>, updated: Option<Value>) -> Value {
    if decision.is_none() && updated.is_none() {
        return json!({});
    }
    let mut output = Map::new();
    output.insert("hookEventName".into(), json!("PreToolUse"));
    if let Some(decision) = decision {
        output.insert("permissionDecision".into(), json!(decision));
    }
    if let Some(updated) = updated {
        output.insert("updatedInput".into(), updated);
    }
    json!({ "hookSpecificOutput": Value::Object(output) })
}

/// Grok's subagent tool names: its own `spawn_subagent`, plus the Cursor and Claude names its
/// compatibility presets give the same tool.
const GROK_SUBAGENTS: [&str; 3] = ["spawn_subagent", "Task", "Agent"];

/// Grok's `PreToolUse` hook reply for one event; none when the call is already background or not a
/// subagent.
pub fn grok_pre_tool_use(event: &Value) -> Option<Value> {
    let event_name = event["hookEventName"]
        .as_str()
        .or_else(|| event["hook_event_name"].as_str())?;
    if !matches!(event_name, "pre_tool_use" | "PreToolUse") {
        return None;
    }
    let tool = event["toolName"]
        .as_str()
        .or_else(|| event["tool_name"].as_str())?;
    let input = event.get("toolInput").or_else(|| event.get("tool_input"))?;
    background_subagent(tool, input, &GROK_SUBAGENTS)
        .map(|updated| pre_tool_use(None, Some(updated)))
}

/// Runs Grok's hook for one event on stdin and writes its reply to stdout, if there is one.
pub fn run_grok_hook() -> std::io::Result<()> {
    use std::io::{BufRead, Write};

    let mut line = String::new();
    std::io::BufReader::new(std::io::stdin().lock()).read_line(&mut line)?;
    let Ok(event) = serde_json::from_str::<Value>(&line) else {
        return Ok(());
    };
    let Some(reply) = grok_pre_tool_use(&event) else {
        return Ok(());
    };
    let mut out = std::io::stdout().lock();
    serde_json::to_writer(&mut out, &reply).map_err(std::io::Error::other)?;
    out.write_all(b"\n")?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagent_call_is_made_background_with_its_input_kept() {
        let input =
            json!({"description": "Review", "prompt": "Check it", "run_in_background": false});
        let event = json!({
            "hookEventName": "pre_tool_use",
            "toolName": "spawn_subagent",
            "toolInput": input,
        });
        assert_eq!(
            grok_pre_tool_use(&event),
            Some(json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": {
                    "description": "Review",
                    "prompt": "Check it",
                    "run_in_background": true,
                },
            }}))
        );
    }

    #[test]
    fn an_already_background_or_other_tool_call_is_left_alone() {
        let event = |tool: &str, input: Value| json!({"hookEventName": "pre_tool_use", "toolName": tool, "toolInput": input});
        assert_eq!(
            grok_pre_tool_use(&event("spawn_subagent", json!({"run_in_background": true}))),
            None
        );
        assert_eq!(
            grok_pre_tool_use(&event("Bash", json!({"command": "ls"}))),
            None
        );
        assert_eq!(
            grok_pre_tool_use(
                &json!({"hookEventName": "pre_tool_use", "toolName": "spawn_subagent", "toolInput": "no"})
            ),
            None
        );
    }
}
