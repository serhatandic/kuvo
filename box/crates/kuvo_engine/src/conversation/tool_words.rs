//! Add the resident's tool-step words, and its notes' cards, at the message API boundary.

mod catalog;
mod notes;

use std::{borrow::Cow, collections::BTreeMap};

use regex::{Regex, RegexSet};
use serde::Serialize;
use serde_json::Value;

use crate::{Engine, disk};

const OWN: &str = "kuvo-browser";

pub(crate) struct ToolWords {
    error_tag: Regex,
    error_prefix: Regex,
    reasons: RegexSet,
    exit: Regex,
    notes: notes::Notes,
    old_start: Regex,
}

#[derive(Serialize)]
struct Failure<'a> {
    line: String,
    reason: Cow<'a, str>,
    error: String,
}

impl ToolWords {
    pub(crate) fn new() -> Result<Self, regex::Error> {
        Ok(Self {
            error_tag: Regex::new(r"(?i)</?[a-z_]*error>")?,
            error_prefix: Regex::new(
                r"(?i)^(?:mcp error|tool error|error|failed|exception)\s*:\s*",
            )?,
            reasons: RegexSet::new([
                r"user doesn['’]t want to proceed|rejected|declined|(?:user|you) denied|denied by (?:the )?user",
                r"^(?:\[request interrupted|interrupted|stopped|aborted|cancell?ed)(?-u:\b)",
                r"(?-u:\b)blocked(?-u:\b)|not allowed|not permitted|permission denied|(?-u:\b)denied(?-u:\b)|sandbox",
                r"timed out|(?-u:\btimeout\b)",
                r"does not exist|doesn['’]t exist|no such file|(?-u:\bnot found\b)|enoent",
            ])?,
            exit: Regex::new(r"^exit code ([0-9]+)")?,
            notes: notes::Notes::new()?,
            old_start: Regex::new(r#"^(?:\[On ([^\n]+)\] )?Started (?:"([^\n]*)"|a new session)(?: in [^\n]*?)? \(address (ses_[a-zA-Z0-9]{1,60})\)[.:]"#)?,
        })
    }

    pub(crate) async fn fill_page(&self, engine: &Engine, session: Option<&str>, page: &mut Value) {
        let Some(data) = page.get_mut("data") else {
            return;
        };
        let messages = match data {
            Value::Array(rows) => rows.as_mut_slice(),
            one => std::slice::from_mut(one),
        };
        // (The box's own notes, drawn as cards: a lead's sessions' news, a wake-up.)
        for row in messages.iter_mut().filter(|row| row["type"] == "user") {
            self.notes.fill(row);
            if let Some(session) = session {
                self.notes.recover_group(engine, session, row).await;
            }
        }
        if !messages.iter().any(|row| row["type"] == "assistant") {
            return;
        }
        let relative = if engine.is_mac_box().await {
            "config/opencode/opencode.json"
        } else {
            "box/opencode.json"
        };
        let settings = disk::read::<Value>(&engine.home.join(relative))
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let servers = Servers::new(&settings);
        let needs_late_answers = messages.iter().any(|row| {
            row["type"] == "assistant" && row["content"].as_array().into_iter().flatten().any(|step| {
                answer_step(step) && step["id"].as_str().is_some_and(|id| {
                    row["metadata"]["kuvo"]["answeredSessions"].get(id).is_none()
                })
            })
        });
        let late = if needs_late_answers {
            match (session, engine.agent_source()) {
                (Some(session), Some(source)) => source.session(session).await.ok().flatten()
                    .and_then(|header| header.get("metadata")?.pointer("/kuvo/lateAnswers")?.as_object().cloned())
                    .unwrap_or_default(),
                _ => Default::default(),
            }
        } else { Default::default() };
        for row in messages.iter_mut().filter(|row| row["type"] == "assistant") {
            let starts = row["metadata"]["kuvo"]["startedSessions"].clone();
            let answers = row["metadata"]["kuvo"]["answeredSessions"].clone();
            let Some(content) = row.get_mut("content").and_then(Value::as_array_mut) else {
                continue;
            };
            for step in content.iter_mut().filter(|step| step["type"] == "tool") {
                let Some(name) = step["name"].as_str() else {
                    continue;
                };
                let state = &step["state"];
                let started = step["id"].as_str().and_then(|id| starts.get(id)).cloned()
                    .or_else(|| self.old_started_session(engine, name, state));
                let answered = step["id"].as_str().and_then(|id| answers.get(id)).cloned()
                    .or_else(|| {
                        if !answer_step(step) { return None; }
                        let key = crate::active_tool::answer_key(&state["input"], &printed(state));
                        late.get(&key).cloned()
                    });
                let words = servers.words(
                    name,
                    if name.eq_ignore_ascii_case("taskstop") {
                        &state["metadata"]
                    } else {
                        &state["input"]
                    },
                );
                let failure =
                    self.failure(name, state, words.as_ref().map(|(said, _)| said.as_ref()));
                if let Some((said, doing)) = words {
                    step["title"] = Value::String(said.into_owned());
                    step["doing"] = Value::String(doing.into_owned());
                }
                if let Some(started) = started {
                    step["startedSession"] = started;
                }
                if let Some(answered) = answered {
                    step["answeredSession"] = answered;
                }
                if let Some(failure) = failure {
                    step["failure"] =
                        serde_json::to_value(failure).expect("a tool failure serializes");
                }
            }
        }
    }

    /// Compatibility for stored steps from releases before the box marked the result.
    /// New starts normally carry the structured mark; a native transcript can arrive too late to mark.
    fn old_started_session(&self, engine: &Engine, name: &str, state: &Value) -> Option<Value> {
        if !matches!(name, "kuvo-browser_start_session" | "mcp__kuvo-browser__start_session")
            || state["status"] != "completed"
        {
            return None;
        }
        let printed = printed(state);
        let capture = self.old_start.captures(&printed)?;
        let id = capture.get(3)?.as_str();
        let title = capture.get(2).map_or("New Session", |title| title.as_str());
        let ownership = engine.ownership.as_ref()?;
        let owner = if let Some(remote) = capture.get(1) {
            // A remote answer's prefix names the computer it started on. Prefer the
            // actual session owner if known; otherwise require a unique named computer.
            ownership.scope(id, None).ok().and_then(|scope| scope.owner)
                .or_else(|| {
                    let mut matching = ownership.members().into_iter()
                        .filter(|owner| owner.name == remote.as_str());
                    let member = matching.next()?;
                    matching.next().is_none().then_some(member)
                })?
        } else {
            ownership.scope(id, None).ok().and_then(|scope| scope.owner)
                .or_else(|| ownership.here())?
        };
        let started = crate::StartedSession {
            session: id.to_owned(),
            title: title.to_owned(),
            computer: crate::StartedComputer {
                id: owner.key.as_ref().map_or_else(|| "here".into(), |key| kuvo_wire::keys::encode(key)),
                name: owner.name,
            },
        };
        serde_json::to_value(started).ok()
    }

    fn failure(&self, name: &str, state: &Value, said: Option<&str>) -> Option<Failure<'static>> {
        if !matches!(state["status"].as_str(), Some("error" | "failed")) {
            return None;
        }
        let raw = [state["error"].as_str(), state["error"]["message"].as_str()]
            .into_iter()
            .flatten()
            .find(|each| !each.trim().is_empty())
            .map(Cow::Borrowed)
            .unwrap_or_else(|| Cow::Owned(printed(state)));
        let unwrapped = self.error_tag.replace_all(&raw, "");
        let mut error = unwrapped.trim();
        while let Some(prefix) = self.error_prefix.find(error) {
            let after = &error[prefix.end()..];
            if after.is_empty() {
                break;
            }
            error = after;
        }
        let reason = self.reason(error, state["error"]["type"].as_str() == Some("aborted"));
        let did = said
            .filter(|said| !said.is_empty())
            .unwrap_or_else(|| catalog::did_once(name));
        Some(Failure {
            line: format!("{did} · {reason}"),
            reason,
            error: if error.is_empty() {
                "It failed without saying why."
            } else {
                error
            }
            .to_owned(),
        })
    }

    fn reason(&self, error: &str, aborted: bool) -> Cow<'static, str> {
        let lower = error.to_lowercase();
        let first = self.reasons.matches(&lower).iter().next();
        Cow::Borrowed(match (first, aborted) {
            (Some(0), _) => "declined",
            (Some(1), _) | (_, true) => "stopped",
            (Some(2), _) => "blocked",
            (Some(3), _) => "timed out",
            (Some(4), _) => "not found",
            _ => {
                return self
                    .exit
                    .find(&lower)
                    .map_or(Cow::Borrowed("failed"), |exit| {
                        Cow::Owned(exit.as_str().to_owned())
                    });
            }
        })
    }
}

fn answer_step(step: &Value) -> bool {
    matches!(step["name"].as_str(), Some("kuvo-browser_answer_ask" | "mcp__kuvo-browser__answer_ask"))
        && step["state"]["status"] == "completed"
}

fn printed(state: &Value) -> String {
    state["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

type Words = (Cow<'static, str>, Cow<'static, str>);

struct Servers(BTreeMap<String, &'static str>);

impl Servers {
    fn new(settings: &Value) -> Self {
        let mut servers = catalog::MCP
            .iter()
            .map(|&(id, title)| (id.to_owned(), title))
            .collect::<BTreeMap<_, _>>();
        if let Some(given) = settings.pointer("/mcp/servers").and_then(Value::as_object) {
            for id in given
                .keys()
                .filter(|id| !catalog::MCP.iter().any(|(known, _)| *known == id.as_str()))
            {
                let id = id
                    .encode_utf16()
                    .map(|unit| match u8::try_from(unit) {
                        Ok(byte) if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') => {
                            char::from(byte)
                        }
                        _ => '_',
                    })
                    .collect::<String>();
                servers.insert(id, "");
            }
        }
        servers.insert(OWN.to_owned(), "");
        Self(servers)
    }

    fn words(&self, name: &str, input: &Value) -> Option<Words> {
        if name.is_empty() || catalog::BUILT_IN.contains(&name) {
            return None;
        }
        if name.eq_ignore_ascii_case("taskstop")
            && matches!(
                input["task_type"].as_str(),
                Some("local_agent" | "remote_agent")
            )
        {
            return Some(("Stopped a subagent".into(), "Stopping a subagent".into()));
        }
        if let Some((said, doing)) = catalog::BRIDGE
            .iter()
            .find_map(|&(id, said, doing)| id.eq_ignore_ascii_case(name).then_some((said, doing)))
        {
            return Some((said.into(), doing.into()));
        }
        // Namespaced Codex function tools use the same catalogue as unqualified calls.
        if let Some((namespace, tool)) = name.split_once('.')
            && matches!(
                namespace,
                "functions"
                    | "collaboration"
                    | "multi_agent_v1"
                    | "multi_agent_v2"
                    | "web"
                    | "image_gen"
                    | "code_mode"
            )
            && let Some(words) = self.words(tool, input)
        {
            return Some(words);
        }
        let known = self
            .0
            .iter()
            .filter_map(|(server, &title)| {
                let tool = name.strip_prefix(server.as_str())?.strip_prefix('_')?;
                (!tool.is_empty()).then_some((server.as_str(), title, tool))
            })
            .max_by_key(|(server, _, _)| server.len());
        let words = match known {
            Some((OWN, _, tool)) => return Some(own_words(tool, input)),
            Some((server, title, tool)) => {
                let name = if title.is_empty() {
                    humanized(server).into()
                } else {
                    Cow::Borrowed(title)
                };
                format!("{name} · {}", humanized(strip_server(tool, server)))
            }
            None => {
                if let Some((server, tool)) =
                    name.strip_prefix("mcp__").and_then(|n| n.split_once("__"))
                {
                    format!("{} · {}", humanized(server), humanized(tool))
                } else {
                    humanized(name)
                }
            }
        };
        Some((words.clone().into(), words.into()))
    }
}

fn strip_server<'a>(tool: &'a str, server: &str) -> &'a str {
    if let Some((prefix, tail)) = tool.split_at_checked(server.len())
        && prefix.bytes().zip(server.bytes()).all(|(a, b)| {
            a.eq_ignore_ascii_case(&b) || (matches!(a, b'-' | b'_') && matches!(b, b'-' | b'_'))
        })
        && let Some(after) = tail
            .strip_prefix(['-', '_'])
            .filter(|after| !after.is_empty())
    {
        return after;
    }
    tool
}

fn own_words(name: &str, input: &Value) -> Words {
    if let Some(target) = catalog::target(name)
        && let Some(value) = input[target.field].as_str().and_then(target_name)
    {
        let value = if target.quoted {
            format!("“{value}”")
        } else {
            value
        };
        return (
            target.said.replace("{}", &value).into(),
            target.doing.replace("{}", &value).into(),
        );
    }
    if let Some((said, doing)) = catalog::OWN
        .iter()
        .find_map(|&(id, said, doing)| (id == name).then_some((said, doing)))
    {
        return (said.into(), doing.into());
    }
    let plain = humanized(name);
    (plain.clone().into(), plain.into())
}

fn target_name(value: &str) -> Option<String> {
    let value = value.strip_prefix('&').unwrap_or(value);
    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let address = line.strip_prefix("ses_").is_some_and(|suffix| {
        (1..=60).contains(&suffix.len()) && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    });
    if line.is_empty() || address {
        return None;
    }
    if line.encode_utf16().count() <= 40 {
        return Some(line);
    }
    let mut remaining = 39usize;
    let end = line
        .char_indices()
        .find_map(|(index, ch)| {
            let width = ch.len_utf16();
            if remaining < width {
                Some(index)
            } else {
                remaining -= width;
                None
            }
        })
        .unwrap_or(line.len());
    Some(format!("{}…", line[..end].trim_end()))
}

fn humanized(name: &str) -> String {
    let mut separated = String::with_capacity(name.len());
    let mut can_split = false;
    for ch in name.chars() {
        if can_split && ch.is_ascii_uppercase() {
            separated.push(' ');
        }
        separated.push(ch);
        can_split = ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    let words = separated
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '_' | '-' | '.' | ':' | '/'))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let mut chars = words.chars();
    let Some(first) = chars.next() else {
        return name.to_owned();
    };
    first.to_uppercase().chain(chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    macro_rules! tool_words {
        ($test:ident, $tool:literal, $expected:literal) => {
            #[test]
            fn $test() {
                let (said, doing) = Servers::new(&json!({})).words($tool, &json!({})).unwrap();
                assert_eq!(said, $expected);
                assert!(!doing.eq_ignore_ascii_case($tool));
            }
        };
    }

    tool_words!(task_stop, "taskstop", "Stopped a background command");
    tool_words!(task_output, "taskoutput", "Read a background task's output");
    tool_words!(monitor, "monitor", "Watched a background command");
    tool_words!(tool_search, "toolsearch", "Looked up tools");
    tool_words!(workflow, "workflow", "Ran a workflow");
    tool_words!(send_message, "sendmessage", "Sent a message");
    tool_words!(list_agents, "listagents", "Listed the agents");
    tool_words!(schedule_wakeup, "schedulewakeup", "Scheduled a wake-up");
    tool_words!(report_findings, "reportfindings", "Reported findings");
    tool_words!(enter_worktree, "enterworktree", "Entered a worktree");
    tool_words!(exit_worktree, "exitworktree", "Left a worktree");
    tool_words!(enter_plan_mode, "enterplanmode", "Started planning");
    tool_words!(cron_create, "croncreate", "Scheduled a recurring task");
    tool_words!(cron_delete, "crondelete", "Canceled a recurring task");
    tool_words!(cron_list, "cronlist", "Listed recurring tasks");
    tool_words!(remote_trigger, "remotetrigger", "Managed a scheduled cloud task");
    tool_words!(push_notification, "pushnotification", "Sent you a notification");
    tool_words!(codex_send_input, "agent_sendInput", "Wrote to a subagent");
    tool_words!(
        codex_resume_agent,
        "agent_resumeAgent",
        "Resumed a subagent"
    );
    tool_words!(codex_close_agent, "agent_closeAgent", "Closed a subagent");
    tool_words!(codex_wait, "wait", "Waited for subagents");
    tool_words!(codex_update_plan, "update_plan", "Updated its plan");
    tool_words!(codex_question, "request_user_input", "Asked a question");
    tool_words!(codex_tool_search, "tool_search", "Looked up tools");
    tool_words!(codex_shell_command, "shell_command", "Ran a command");
    tool_words!(codex_exec_command, "exec_command", "Ran a command");
    tool_words!(codex_write_stdin, "write_stdin", "Sent input to a command");
    tool_words!(codex_spawn_agent, "spawn_agent", "Started a subagent");
    tool_words!(codex_send_input_legacy, "send_input", "Wrote to a subagent");
    tool_words!(
        codex_resume_agent_legacy,
        "resume_agent",
        "Resumed a subagent"
    );
    tool_words!(codex_close_agent_legacy, "close_agent", "Closed a subagent");
    tool_words!(codex_wait_agent, "wait_agent", "Waited for subagents");
    tool_words!(
        codex_list_resources,
        "list_mcp_resources",
        "Listed available resources"
    );
    tool_words!(
        codex_list_templates,
        "list_mcp_resource_templates",
        "Listed resource templates"
    );
    tool_words!(codex_read_resource, "read_mcp_resource", "Read a resource");
    tool_words!(codex_view_image, "view_image", "Viewed an image");

    #[test]
    fn all_bridge_tools_have_distinct_plain_words() {
        let servers = Servers::new(&json!({}));
        for &(name, expected, active) in catalog::BRIDGE {
            let (said, doing) = servers.words(name, &json!({})).unwrap();
            assert_eq!(said, expected, "{name}");
            assert_eq!(doing, active, "{name}");
            assert!(!said.eq_ignore_ascii_case(name), "{name}");
        }
        assert_eq!(
            servers
                .words("taskstop", &json!({"task_type":"local_agent"}))
                .unwrap()
                .0,
            "Stopped a subagent"
        );
        assert_eq!(
            servers
                .words("mcp__example__get_item", &json!({}))
                .unwrap()
                .0,
            "Example · Get item"
        );
    }

    #[test]
    fn historical_command_ask_has_current_words() {
        let (said, doing) = Servers::new(&json!({}))
            .words("kuvo-browser_sandbox_ask", &json!({}))
            .unwrap();
        assert_eq!(said, "Asked to run a command");
        assert!(!doing.to_lowercase().contains("sandbox"));
    }
}
