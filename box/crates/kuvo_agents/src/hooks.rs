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

/// The reply where a step was only to be weighed: refused for `why`, or left to the agent's flow.
pub fn weighed(why: Option<&str>) -> Value {
    let mut reply = pre_tool_use(why.map(|_| "deny"), None);
    if let Some(why) = why {
        reply["hookSpecificOutput"]["permissionDecisionReason"] = json!(why);
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagent_call_is_made_background_with_its_input_kept() {
        let updated = background_subagent(
            "Task",
            &json!({"description": "Review", "prompt": "Check it", "run_in_background": false}),
            &["Task"],
        );
        assert_eq!(
            pre_tool_use(None, updated),
            json!({"hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": {
                    "description": "Review",
                    "prompt": "Check it",
                    "run_in_background": true,
                },
            }})
        );
    }

    #[test]
    fn an_already_background_or_other_tool_call_is_left_alone() {
        for (tool, input) in [
            ("Task", json!({"run_in_background": true})),
            ("Bash", json!({"command": "ls"})),
            ("Task", json!("no")),
        ] {
            assert_eq!(background_subagent(tool, &input, &["Task"]), None, "{tool}");
        }
        assert_eq!(pre_tool_use(None, None), json!({}));
    }
}
