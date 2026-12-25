use std::{io, sync::Arc};

use kuvo_protocol::approval::Asks;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::file_change::file_change;
use crate::saved_outputs;
use crate::session::{
    Answer, AskSink, Decision, Field, FieldKind, FormOption, PermissionAsk, Preflight, QuestionAsk,
};

/// What Claude Code asks before it does it: its hook (`PreToolUse`) is told of every tool.
pub(crate) const ASKS_KUVO: Asks = Asks::EVERYTHING;

#[derive(Deserialize)]
#[serde(tag = "subtype", rename_all = "snake_case")]
pub(super) enum Request {
    CanUseTool {
        tool_name: String,
        input: Value,
        tool_use_id: Option<String>,
        #[serde(default)]
        permission_suggestions: Vec<Value>,
        title: Option<String>,
        description: Option<String>,
        #[serde(default, alias = "agentID")]
        agent_id: Option<String>,
        #[serde(default, alias = "agentType")]
        agent_type: Option<String>,
    },
    HookCallback {
        callback_id: String,
        input: Hook,
        tool_use_id: Option<String>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
pub(super) struct Hook {
    hook_event_name: String,
    tool_name: Option<String>,
    tool_input: Option<Value>,
    tool_use_id: Option<String>,
    #[serde(default, alias = "agentID")]
    agent_id: Option<String>,
    #[serde(default, alias = "agentType")]
    agent_type: Option<String>,
    /// What the tool came back with, once it ran (`PostToolUse`).
    tool_response: Option<Value>,
}

/// What a command came back with, as Claude Code's hook says it after one succeeded.
pub(super) struct Printed(Map<String, Value>);

/// The most of an output Claude Code gives its agent whole, unless its limit is set. Past it, the
/// agent gets the beginning, and the file all of it is in.
const WHOLE: usize = 30_000;

impl Printed {
    /// The hook's answer. Claude Code runs with a higher limit so that a failure keeps its error
    /// (`turn_launch`): a success past its own is told as it is without that, or stays whole where
    /// it can't be saved.
    pub fn answer(mut self, home: &std::path::Path, session: &str) -> Value {
        let unchanged = json!({});
        // (Past the higher limit too, Claude Code has done so itself.)
        if self.0.get("isImage") == Some(&Value::Bool(true)) || self.0.contains_key("persistedOutputPath") {
            return unchanged;
        }
        let Some(Value::String(whole)) = self.0.get("stdout") else { return unchanged };
        let Some((end, _)) = whole.char_indices().nth(WHOLE) else { return unchanged };
        let (beginning, size) = (whole[..end].to_owned(), whole.len());
        let root = saved_outputs::root(home);
        let file = match saved_outputs::save(&root, Some(session), "output", whole.as_bytes(), true) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("A command's long output couldn't be saved, so Claude Code gets all of it: {error}");
                return unchanged;
            }
        };
        self.0.insert("stdout".into(), beginning.into());
        self.0.insert("persistedOutputPath".into(), file.to_string_lossy().into());
        self.0.insert("persistedOutputSize".into(), size.into());
        json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "updatedToolOutput": self.0}})
    }
}

/// The hook Claude Code calls once a command succeeded. (It has one for a failed command too, which
/// can't change what the agent gets.)
pub(super) const PRINTED: &str = "kuvo-post-tool-use";

impl Request {
    /// What a command printed, where this is about one that ran: nothing to be asked or allowed.
    pub(super) fn printed(&mut self) -> Option<Printed> {
        let Self::HookCallback { callback_id, input, .. } = self else { return None };
        if callback_id != PRINTED {
            return None;
        }
        Some(Printed(match input.tool_response.take() {
            Some(Value::Object(response)) => response,
            _ => Map::new(),
        }))
    }

    /// Its PreToolUse hook (which only weighs your rules), rather than a question for you.
    pub(crate) fn is_hook(&self) -> bool {
        matches!(self, Self::HookCallback { .. })
    }
    pub fn agent_type(&self) -> Option<&str> {
        match self {
            Self::CanUseTool { agent_type, .. } => agent_type.as_deref(),
            Self::HookCallback { input, .. } => input.agent_type.as_deref(),
            Self::Other => None,
        }
    }
    pub(crate) fn tool_id(&self) -> Option<&str> {
        match self {
            Self::CanUseTool { tool_use_id, .. } => tool_use_id.as_deref(),
            Self::HookCallback {
                tool_use_id, input, ..
            } => tool_use_id.as_deref().or(input.tool_use_id.as_deref()),
            Self::Other => None,
        }
    }
    pub fn agent_id(&self) -> Option<&str> {
        match self {
            Self::CanUseTool { agent_id, .. } => agent_id.as_deref(),
            Self::HookCallback { input, .. } => input.agent_id.as_deref(),
            Self::Other => None,
        }
    }
    pub(crate) fn stable_id<'a>(&'a self, request: &'a str) -> &'a str {
        match self {
            Self::CanUseTool {
                tool_use_id: Some(id),
                ..
            } => id,
            // A hook cancellation must not withdraw a separate can_use_tool ask.
            _ => request,
        }
    }

    /// What Claude Code is told when the turn asking this is stopped: no.
    pub fn stopped(&self) -> Option<Value> {
        match self {
            Self::CanUseTool {
                tool_name,
                tool_use_id,
                ..
            } => Some(deny(
                if tool_name == "AskUserQuestion" {
                    "The user dismissed the question."
                } else {
                    "The user declined this."
                },
                tool_use_id.clone(),
            )),
            _ => None,
        }
    }

    pub async fn answer(
        self,
        sink: Option<Arc<dyn AskSink>>,
        id: String,
        native_plan: bool,
    ) -> io::Result<Value> {
        match self {
            Self::HookCallback {
                callback_id,
                input,
                tool_use_id,
            } => {
                if callback_id != "kuvo-pre-tool-use" || input.hook_event_name != "PreToolUse" {
                    return Err(io::Error::other("Unknown Claude Code hook."));
                }
                let tool = input.tool_name.unwrap_or_default();
                let input_data = input.tool_input.unwrap_or(Value::Null);
                // A subagent the top-level conversation launches always runs in the background, so
                // the turn keeps taking steps and the person's messages while it works. (A
                // subagent's own launches are its parent's business: its background flag isn't
                // available there.)
                let background = input.agent_id.is_none().then(|| {
                    crate::hooks::background_subagent(
                        &tool,
                        &input_data,
                        &["Agent", "Task"],
                    )
                }).flatten();
                let ask = permission(
                    id,
                    &tool,
                    &input_data,
                    tool_use_id.or(input.tool_use_id),
                    None,
                );
                let edit = ask.action == "edit";
                // (None for a turn being stopped, or a subagent's that ended: your settings had no
                // say in it.)
                let Some(sink) = sink else {
                    return Ok(refused("Kuvo Code stopped this."));
                };
                let verdict = sink.preflight(ask, native_plan).await?;
                // In plan mode its edits are its own to weigh: its plan, to its file, goes; any
                // other edit it asks about, and that's refused. Asking first would refuse its plan.
                let verdict = if verdict == Preflight::Ask && edit && native_plan {
                    Preflight::NoOverride
                } else {
                    verdict
                };
                Ok(match verdict {
                    Preflight::NoOverride => crate::hooks::pre_tool_use(None, background),
                    Preflight::Ask => crate::hooks::pre_tool_use(Some("ask"), background),
                    Preflight::Deny => refused(
                        "Kuvo Code's settings don't allow this (Settings › Permissions, or this session's rules).",
                    ),
                })
            }
            Self::CanUseTool {
                tool_name,
                input,
                tool_use_id,
                permission_suggestions,
                title,
                description,
                ..
            } => {
                let Some(sink) = sink else {
                    return Ok(deny("There's no turn under way for this.", tool_use_id));
                };
                if tool_name == "ExitPlanMode" {
                    return Ok(if native_plan {
                        deny(
                            "The plan is shown to the user. Stop here and wait: they'll switch out of plan mode and ask you to build it when they're ready.",
                            tool_use_id,
                        )
                    } else {
                        allow(input, tool_use_id)
                    });
                }
                if tool_name == "AskUserQuestion" {
                    return answer_question(sink, id, input, tool_use_id).await;
                }
                let ask = permission(
                    id,
                    &tool_name,
                    &input,
                    tool_use_id.clone(),
                    title.or(description),
                );
                let reply = sink.permission(ask).await?;
                if reply.decision == Decision::Reject {
                    return Ok(deny(reply.words().unwrap_or("The user declined this."), tool_use_id));
                }
                let mut response = allow(input, tool_use_id);
                if reply.decision == Decision::Always {
                    response["updatedPermissions"] = Value::Array(
                        permission_suggestions
                            .into_iter()
                            .filter_map(|suggestion| {
                                let mut suggestion = suggestion.as_object()?.clone();
                                suggestion.insert("destination".into(), "session".into());
                                Some(Value::Object(suggestion))
                            })
                            .collect(),
                    );
                }
                Ok(response)
            }
            Self::Other => Err(io::Error::other("Unknown Claude Code control request.")),
        }
    }
}

fn permission(
    id: String,
    tool: &str,
    input: &Value,
    tool_call_id: Option<String>,
    message: Option<String>,
) -> PermissionAsk {
    let text = |value: &Value| match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    let mut metadata = Map::new();
    let (action, resource) = match tool {
        "Bash" => {
            // (The model's own words for what it's for.)
            if let Some(why) = input["description"].as_str() {
                metadata.insert("why".into(), json!(why));
            }
            ("shell".into(), text(&input["command"]))
        }
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            let path = input["file_path"]
                .as_str()
                .or(input["notebook_path"].as_str())
                .unwrap_or_default();
            // What the edit would do to its file, for the card.
            if let Some(preview) = preview(tool, input) {
                metadata.insert("files".into(), Value::Array(vec![preview]));
            }
            ("edit".into(), path.to_owned())
        }
        "Read" | "Glob" | "Grep" | "LS" => (
            "read".into(),
            input["file_path"]
                .as_str()
                .or(input["path"].as_str())
                .unwrap_or("*")
                .to_owned(),
        ),
        "WebFetch" => ("webfetch".into(), text(&input["url"])),
        "WebSearch" => ("websearch".into(), text(&input["query"])),
        name => (super::tools::kuvo_tool(name, input).0, "*".into()),
    };
    let unclassified = kuvo_store::own_tools::tool(&action).is_some_and(|tool| tool.starts_with("integration_") && tool != "integration_list");
    let action = crate::tool_relay::integration_action(&action, input).unwrap_or(action);
    PermissionAsk {
        id,
        tool_call_id,
        action,
        resources: vec![resource],
        save: Vec::new(),
        message,
        metadata,
        already_weighed: false,
        unclassified,
    }
}

/// What an edit would do to its file: Write's new content, or the file with
/// Edit's (or each of MultiEdit's) strings replaced.
fn preview(tool: &str, input: &Value) -> Option<Value> {
    let path = input["file_path"]
        .as_str()
        .filter(|path| !path.is_empty())?;
    let before = std::fs::read_to_string(path).ok();
    if tool == "Write" {
        let after = input["content"].as_str().unwrap_or_default();
        return Some(file_change(path, before.as_deref(), Some(after)));
    }
    let before = before?;
    let edits = if tool == "MultiEdit" {
        input["edits"].as_array().cloned().unwrap_or_default()
    } else {
        vec![input.clone()]
    };
    let mut after = before.clone();
    for edit in &edits {
        let old = edit["old_string"].as_str()?;
        let new = edit["new_string"].as_str().unwrap_or_default();
        after = if edit["replace_all"] == true {
            after.replace(old, new)
        } else {
            after.replacen(old, new, 1)
        };
    }
    Some(file_change(path, Some(&before), Some(&after)))
}

/// The hook's no, and why.
fn refused(reason: &str) -> Value {
    json!({"hookSpecificOutput": {
        "hookEventName":"PreToolUse", "permissionDecision":"deny", "permissionDecisionReason":reason
    }})
}

fn deny(message: &str, id: Option<String>) -> Value {
    with_tool_id(json!({"behavior":"deny", "message":message}), id)
}

fn allow(input: Value, id: Option<String>) -> Value {
    with_tool_id(json!({"behavior":"allow", "updatedInput":input}), id)
}

fn with_tool_id(mut response: Value, id: Option<String>) -> Value {
    if let Some(id) = id {
        response["toolUseID"] = id.into();
    }
    response
}

#[derive(Deserialize)]
struct Question {
    question: String,
    header: Option<String>,
    #[serde(rename = "multiSelect", default)]
    multi_select: bool,
    #[serde(default)]
    options: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    label: String,
    description: Option<String>,
}

async fn answer_question(
    sink: Arc<dyn AskSink>,
    id: String,
    mut input: Value,
    tool_call_id: Option<String>,
) -> io::Result<Value> {
    let questions: Vec<Question> = serde_json::from_value(input["questions"].clone())?;
    let fields = questions
        .iter()
        .enumerate()
        .map(|(index, question)| {
            let options = question
                .options
                .iter()
                .map(|option| FormOption {
                    value: option.label.clone(),
                    label: option.label.clone(),
                    description: option.description.clone(),
                })
                .collect();
            Field {
                key: format!("q{index}"),
                title: question
                    .header
                    .clone()
                    .or_else(|| Some(format!("Question {}", index + 1))),
                description: Some(question.question.clone()),
                required: true,
                kind: if question.multi_select {
                    FieldKind::MultiSelect {
                        options,
                        custom: true,
                    }
                } else {
                    FieldKind::String {
                        options,
                        custom: true,
                        format: None,
                    }
                },
            }
        })
        .collect();
    let title = match questions.as_slice() {
        [only] => only.header.clone().unwrap_or_else(|| "Question".into()),
        _ => "Questions".into(),
    };
    let answer = sink
        .post_question(QuestionAsk {
            id,
            title,
            fields,
            tool_call_id: tool_call_id.clone(),
            metadata: Map::new(),
        })
        .await?;
    match answer {
        Answer::Queued { .. } => Err(io::Error::other("Unexpected queued question answer.")),
        Answer::Dismissed { reason } => Ok(deny(
            reason
                .as_deref()
                .unwrap_or("The user dismissed the question."),
            tool_call_id,
        )),
        Answer::Submitted(values) => {
            let answers: Map<String, Value> = questions
                .into_iter()
                .enumerate()
                .map(|(index, question)| {
                    let value = match &values.get(&format!("q{index}")) {
                        Some(Value::Array(items)) => items
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", "),
                        Some(Value::String(value)) => value.clone(),
                        _ => String::new(),
                    };
                    (question.question, Value::String(value))
                })
                .collect();
            input["answers"] = Value::Object(answers);
            Ok(allow(input, tool_call_id))
        }
    }
}

#[cfg(test)]
mod printed_tests {
    use super::*;

    fn answer(home: &std::path::Path, response: Value) -> Value {
        serde_json::from_value::<Request>(json!({
            "subtype":"hook_callback", "callback_id":PRINTED, "tool_use_id":"t",
            "input":{"hook_event_name":"PostToolUse", "tool_name":"Bash", "tool_input":{"command":"make"}, "tool_response":response},
        }))
        .unwrap()
        .printed()
        .unwrap()
        .answer(home, "ses_one")
    }

    #[test]
    fn a_success_past_claude_codes_own_limit_is_told_as_before() {
        let home = tempfile::tempdir().unwrap();
        let whole = "é line of it\n".repeat(3_000) + "RESULT: passed";
        let said = json!({"stdout":whole, "stderr":"note", "interrupted":false, "isImage":false});
        let told = answer(home.path(), said.clone());
        let output = &told["hookSpecificOutput"]["updatedToolOutput"];
        assert_eq!(output["stdout"].as_str().unwrap(), whole.chars().take(30_000).collect::<String>());
        assert_eq!((&output["stderr"], &output["interrupted"], &output["persistedOutputSize"]), (&json!("note"), &json!(false), &json!(whole.len())));
        let file = std::path::Path::new(output["persistedOutputPath"].as_str().unwrap());
        assert_eq!(std::fs::read_to_string(file).unwrap(), whole);
        assert_eq!(file.parent(), saved_outputs::folder(&saved_outputs::root(home.path()), "ses_one").as_deref());

        for left in [
            json!({"stdout":&whole[..20_000], "stderr":""}),
            json!({"stdout":whole, "stderr":"", "isImage":true}),
            json!({"stdout":whole, "stderr":"", "persistedOutputPath":"/x"}),
            json!("words"),
            json!(null),
        ] {
            assert_eq!(answer(home.path(), left.clone()), json!({}));
        }

        // (Where its folder goes, there's a file: as on a full disk, nothing can be written.)
        let full = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(full.path().join("run/agents")).unwrap();
        std::fs::write(saved_outputs::root(full.path()), "").unwrap();
        assert_eq!(answer(full.path(), said), json!({}));
    }
}
