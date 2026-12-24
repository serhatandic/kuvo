//! Add the resident's tool-step words, and its notes' cards, at the message API boundary.

mod catalog;
mod notes;

use std::{borrow::Cow, collections::BTreeMap, sync::LazyLock};

use regex::{Regex, RegexSet};
use serde::Serialize;
use serde_json::Value;

use crate::{Engine, SendOutcome, SendResult};

/// Whether a step is Kuvo's own `tool`: by the server's name, its old one, or the old one as
/// some agents spelled it.
pub(super) fn own(name: &str, tool: &str) -> bool {
    kuvo_store::own_tools::is(name, tool)
        || ["kuvo_browser_", "mcp__kuvo_browser__"].iter().any(|old| name.strip_prefix(old) == Some(tool))
}

/// The tool a step runs, by its bare name: Kuvo's own without its server, and the one
/// `call_tool` runs once its input names it.
pub(super) fn bare_tool(name: &str, input: &Value) -> String {
    let called = kuvo_store::own_tools::called(name, input).map(|(name, _)| name);
    let name = called.as_deref().unwrap_or(name);
    kuvo_store::own_tools::tool(name).unwrap_or(name).to_ascii_lowercase()
}

/// The words of a tool the catalogue knows ("Took a screenshot", "Taking a screenshot"): `name` as its
/// step has it, `bare` without its server.
pub(super) fn known(name: &str, bare: &str) -> Option<(&'static str, &'static str)> {
    let own = || {
        kuvo_store::own_tools::tool(name)?;
        catalog::OWN.iter().find_map(|&(id, said, doing)| (id == bare).then_some((said, doing)))
    };
    own().or_else(|| catalog::bridge_words(name, &Value::Null)).or_else(|| catalog::bridge_words(bare, &Value::Null))
}

/// The service whose tool a step uses, by its name: an integration's, or another server's that's
/// known or named in the tool ("Linear"). None for Kuvo's own and an agent's.
pub(super) fn service(name: &str, input: &Value) -> Option<String> {
    let titled = |id: &str| {
        let known = catalog::MCP.iter().find(|(server, _)| server.eq_ignore_ascii_case(id));
        known.map_or_else(|| service_name(id), |(_, title)| (*title).to_owned())
    };
    if let Some(id) = kuvo_store::own_tools::integration(name, input) {
        return Some(titled(id));
    }
    if kuvo_store::own_tools::tool(name).is_some() {
        return None;
    }
    if let Some((server, _)) = name.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) {
        return Some(titled(server));
    }
    let of = |server: &str| name.strip_prefix(server).is_some_and(|rest| rest.starts_with('_'));
    catalog::MCP.iter().filter(|(server, _)| of(server)).max_by_key(|(server, _)| server.len()).map(|(_, title)| (*title).to_owned())
}

/// A server's name as words: "mcp-linear-app", an integration's address, is "Linear".
fn service_name(id: &str) -> String {
    let mut parts: Vec<&str> = id.split(['-', '_', '.']).filter(|part| !part.is_empty()).collect();
    if parts.len() > 1 && matches!(parts[0], "mcp" | "api" | "www") {
        parts.remove(0);
    }
    if parts.len() > 1 && matches!(*parts.last().unwrap_or(&""), "com" | "app" | "dev" | "io" | "ai" | "org" | "net" | "run" | "so" | "mcp") {
        parts.pop();
    }
    let words = parts.join(" ");
    let mut letters = words.chars();
    letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect()
}

/// Whether a finished step is one of the turn's steps, as its folded line counts them: words sent
/// elsewhere and files shown to you stand on their own.
pub(super) fn counts(name: &str, input: &Value) -> bool {
    !matches!(bare_tool(name, input).as_str(), "send_message" | "start_session" | "answer_ask" | "show_file")
}

/// Why a step failed, as its error says, in the order they're told apart: declined, stopped,
/// blocked, timed out, not found.
static REASONS: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"user doesn['’]t want to proceed|rejected|declined|(?:user|you) denied|denied by (?:the )?user",
        r"^(?:\[request interrupted|interrupted|stopped|aborted|cancell?ed)(?-u:\b)",
        r"(?-u:\b)blocked(?-u:\b)|not allowed|not permitted|permission denied|(?-u:\b)denied(?-u:\b)|sandbox",
        r"timed out|(?-u:\btimeout\b)",
        r"does not exist|doesn['’]t exist|no such file|(?-u:\bnot found\b)|enoent",
    ])
    .expect("the reasons a step fails for")
});

/// Whether a failed step never ran, or was stopped, as its error says.
pub(super) fn refusal_or_stop(error: &Value) -> Option<&'static str> {
    let said = error.as_str().or_else(|| error["message"].as_str()).unwrap_or_default();
    match (REASONS.matches(&said.to_lowercase()).iter().next(), error["type"] == "aborted") {
        (Some(0 | 2), _) => Some("not allowed"),
        (Some(1), _) | (_, true) => Some("stopped"),
        _ => None,
    }
}

pub(crate) struct ToolWords {
    error_tag: Regex,
    error_prefix: Regex,
    exit: Regex,
    notes: notes::Notes,
    old_start: Regex,
    scheduled: Regex,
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
            exit: Regex::new(r"^exit code ([0-9]+)")?,
            notes: notes::Notes::new()?,
            old_start: Regex::new(r#"^(?:\[On ([^\n]+)\] )?Started (?:"([^\n]*)"|a new session)(?: in [^\n]*?)? \(address (ses_[a-zA-Z0-9]{1,60})\)[.:]"#)?,
            // (A wake-up's id starts with when it's due, in seconds: `kuvo-wake` and this box name it so.)
            scheduled: Regex::new(r"^Scheduled ([0-9]{9,11})-[A-Za-z0-9]")?,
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
        let settings = kuvo_store::settings::value_async(&engine.home, kuvo_os::mac_box::mac_home(&engine.home)).await
            .unwrap_or_default();
        let servers = Servers::new(&settings);
        let needs_late_answers = messages.iter().any(|row| {
            row["type"] == "assistant" && row["content"].as_array().into_iter().flatten().any(|step| {
                answer_step(step) && step["id"].as_str().is_some_and(|id| {
                    row["metadata"]["kuvo"]["answeredSessions"].get(id).is_none()
                })
            })
        });
        let needs_late_sends = messages.iter().any(|row| {
            row["type"] == "assistant" && row["content"].as_array().into_iter().flatten().any(|step| {
                send_step(step) && step["id"].as_str().is_some_and(|id| {
                    row["metadata"]["kuvo"]["sendResults"].get(id).is_none()
                })
            })
        });
        let kept = if needs_late_answers || needs_late_sends {
            match (session, engine.agent_source()) {
                (Some(session), Some(source)) => source.session(session).await.ok().flatten()
                    .and_then(|header| header.get("metadata")?.get("kuvo")?.as_object().cloned())
                    .unwrap_or_default(),
                _ => Default::default(),
            }
        } else { Default::default() };
        for row in messages.iter_mut().filter(|row| row["type"] == "assistant") {
            let starts = row["metadata"]["kuvo"]["startedSessions"].clone();
            let answers = row["metadata"]["kuvo"]["answeredSessions"].clone();
            let results = row["metadata"]["kuvo"]["toolResults"].clone();
            let sends = row["metadata"]["kuvo"]["sendResults"].clone();
            let asks = row["metadata"]["kuvo"]["answeredAsks"].clone();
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
                        kept.get("lateAnswers")?.get(&key).cloned()
                    });
                let lookup = lookup_input(name, &state["input"]);
                let words = match lookup {
                    Some(input) => Some(own_words(kuvo_store::own_tools::FIND, input)),
                    None => servers.words(name, &state["input"], &state["metadata"]),
                };
                // (One that waits on you hasn't done it: its answer comes as a message.)
                let words = asked_words(name, state).map(|said| (said.clone().into(), said.into())).or(words);
                let details = lookup.map(|input| lookup_details(input, state));
                // Even an empty result is authoritative (refusal or no number yet).
                let (wake_at, (cancel_summary, queue_number)) = match step["id"].as_str().and_then(|id| results.get(id)) {
                    Some(result) if state["status"] == "completed" => (
                        result["wakeAt"].as_i64(),
                        (result["cancelSummary"].as_str().map(str::to_owned), result["queueNumber"].as_u64()),
                    ),
                    Some(_) => (None, (None, None)),
                    None => (self.legacy_wake_at(name, state), legacy_reply_fields(name, state)),
                };
                // What it did at once, with the person's Undo (`{answer: "undo"}` on its ID).
                let changed = step["id"].as_str().and_then(|id| results.get(id)?.get("changed")).cloned();
                let is_send = send_step(step);
                let native_error = matches!(state["status"].as_str(), Some("error" | "failed"));
                let integration = native_error
                    .then(|| kuvo_store::own_tools::integration(name, &state["input"]))
                    .flatten()
                    .map(str::to_owned);
                let send_result = is_send.then(|| {
                    step["id"].as_str().and_then(|id| sends.get(id))
                        .and_then(|result| serde_json::from_value::<SendResult>(result.clone()).ok())
                        .or_else(|| self.late_send(state, kept.get("lateSends")))
                        .unwrap_or_else(|| legacy_send(state))
                });
                let reply = is_send.then(|| old_reply(state)).flatten();
                let failure = if is_send { None } else {
                    self.failure(name, state, words.as_ref().map(|(said, _)| said.as_ref()))
                };
                if let Some(details) = details
                    && let Some(state) = step["state"].as_object_mut()
                {
                    state.insert("toolLookup".into(), details);
                }
                if let Some((said, doing)) = words {
                    step["title"] = Value::String(said.into_owned());
                    step["doing"] = Value::String(doing.into_owned());
                }
                let answer = step["id"].as_str().and_then(|id| asks[id].as_str()).map(str::to_owned);
                if let Some(said) = answer.as_deref().and_then(you_answered) {
                    step["youAnswered"] = Value::String(said.to_owned());
                }
                // (It never ran: said so, whatever its agent made of the refusal.)
                let refused = matches!(answer.as_deref(), Some("reject" | "instead"));
                let failure = failure.filter(|_| !refused);
                if let Some(started) = started {
                    step["startedSession"] = started;
                }
                if let Some(answered) = answered {
                    step["answeredSession"] = answered;
                }
                if let Some(reply) = reply {
                    step["sendReply"] = reply;
                }
                if let Some(changed) = changed {
                    step["changed"] = changed;
                }
                if let Some(summary) = cancel_summary {
                    step["cancelSummary"] = Value::String(summary);
                }
                if let Some(number) = queue_number {
                    step["queueNumber"] = Value::from(number);
                }
                if let Some(at) = wake_at {
                    step["wakeAt"] = Value::from(at);
                }
                if let Some(integration) = integration {
                    step["integration"] = Value::String(integration);
                }
                if let Some(result) = send_result {
                    // The stored transcript and the agent's reply stay as they were.
                    // Clients get only our result and words, never the tool's error/schema.
                    if result.outcome != SendOutcome::Sent || native_error {
                        step["state"]["error"] = Value::String(result.words.clone());
                        step["state"]["content"] = serde_json::json!([{"type":"text","text":result.words}]);
                        if let Some(metadata) = step["state"].get_mut("metadata").and_then(Value::as_object_mut) {
                            metadata.remove("output");
                        }
                    }
                    step["sendResult"] = serde_json::to_value(result).expect("a send result serializes");
                    if let Some(fields) = step.as_object_mut() { fields.remove("failure"); }
                }
                if let Some(failure) = failure {
                    step["failure"] =
                        serde_json::to_value(failure).expect("a tool failure serializes");
                }
                if refused && !is_send {
                    never_ran(step);
                }
            }
        }
    }

    /// COMPAT(2027-03-11): Compatibility for stored steps from releases before the box marked the result.
    /// New starts normally carry the structured mark; a native transcript can arrive too late to mark.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    fn old_started_session(&self, engine: &Engine, name: &str, state: &Value) -> Option<Value> {
        if !own(name, "start_session")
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

    /// When a wake-up a step scheduled is due, in milliseconds since the epoch: from the wake-up's
    /// id, which this box made.
    fn legacy_wake_at(&self, name: &str, state: &Value) -> Option<i64> {
        if !own(name, "schedule_wake_up")
            || state["status"] != "completed"
        {
            return None;
        }
        let printed = printed(state);
        let seconds: i64 = self.scheduled.captures(printed.trim_start())?.get(1)?.as_str().parse().ok()?;
        seconds.checked_mul(1000)
    }

    fn late_send(&self, state: &Value, kept: Option<&Value>) -> Option<SendResult> {
        let raw = state["error"].as_str()
            .or_else(|| state["error"]["message"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| printed(state));
        let unwrapped = self.error_tag.replace_all(&raw, "");
        let mut words = unwrapped.trim();
        while let Some(prefix) = self.error_prefix.find(words) {
            words = &words[prefix.end()..];
        }
        let input = &state["input"];
        let input_key = crate::active_tool::answer_key(input, "");
        let mut found = None;
        for (key, entry) in kept?.as_object()? {
            if entry["input"] != input_key { continue; }
            let Some(len) = entry["replyBytes"].as_u64().and_then(|len| usize::try_from(len).ok()) else { continue };
            let Some(reply) = words.get(..len) else { continue };
            // The harness may append a schema to the box's reply. Match only
            // the exact original reply, by length and digest (no tool text stored).
            if key != &crate::active_tool::answer_key(input, reply) { continue; }
            let result = serde_json::from_value::<SendResult>(entry["result"].clone()).ok()?;
            if found.as_ref().is_some_and(|prior| prior != &result) {
                return None;
            }
            found = Some(result);
        }
        found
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
        // A command stopped while it ran shows the last of what it printed, as a finished one
        // does; "stopped" is its row's.
        let printed = (name == "shell" && reason == "stopped")
            .then(|| state["metadata"]["output"].as_str())
            .flatten()
            .filter(|output| !output.trim().is_empty());
        let did = said
            .filter(|said| !said.is_empty())
            .unwrap_or_else(|| catalog::did_once(name));
        Some(Failure {
            line: format!("{did} · {reason}"),
            reason,
            error: match printed {
                Some(output) => output,
                None if error.is_empty() => "It failed without saying why.",
                None => error,
            }
            .to_owned(),
        })
    }

    fn reason(&self, error: &str, aborted: bool) -> Cow<'static, str> {
        let lower = error.to_lowercase();
        let first = REASONS.matches(&lower).iter().next();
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

fn send_step(step: &Value) -> bool {
    // Only Kuvo's own tool, not another MCP server or a coding agent's same-named tool.
    step["name"].as_str().is_some_and(|name| own(name, "send_message"))
        && matches!(step["state"]["status"].as_str(), Some("completed" | "error" | "failed"))
}

/// Older transcripts have no mark. A malformed input cannot have sent anything;
/// with valid arguments an unclassified error proves neither refusal nor delivery.
fn legacy_send(state: &Value) -> SendResult {
    let input = &state["input"];
    let named = old_target(state);
    let target = named.as_deref().or(input["to"].as_str()).unwrap_or_default();
    let complete = state["status"] == "completed";
    let valid = ["to", "text"].into_iter().all(|field| {
        input[field].as_str().is_some_and(|text| !text.trim().is_empty())
    }) && input.get("delivery").is_none_or(|value| matches!(value.as_str(), Some("now" | "steer" | "queue")));
    if !valid {
        SendResult::refused(input)
    } else if complete {
        SendResult::sent(target)
    } else {
        SendResult::pending(target)
    }
}

/// Who an older step's message went to, as this box's reply then named them ("Sent to Mira.",
/// "On its way to Mira on Studio.", "It didn't reach Mira."…): a call often named them only by
/// their address. Never cut at a name's first dot ("Rust box 7.2c: updates").
fn old_target(state: &Value) -> Option<String> {
    let error = state["error"].as_str().or_else(|| state["error"]["message"].as_str()).map(str::to_owned);
    [printed(state), error.unwrap_or_default()].iter().find_map(|said| said_target(said.lines().next().unwrap_or_default()))
}

fn said_target(line: &str) -> Option<String> {
    let line = line.trim();
    // (The sentence ends at ". " before the next one, or at its last ".".)
    let head = |rest: &str| -> String {
        let rest = rest.trim_end();
        match rest.find(". ") {
            Some(at) => rest[..at].to_owned(),
            None => rest.strip_suffix('.').unwrap_or(rest).to_owned(),
        }
    };
    let named = if let Some(rest) = line.strip_prefix("Delivered to ").or_else(|| line.strip_prefix("Sent to ")) {
        head(rest)
    } else if let Some(rest) = line.strip_prefix("On its way to ") {
        let rest = head(rest);
        rest.split(" on ").next().unwrap_or_default().to_owned()
    } else if let Some(rest) = line.strip_prefix("It didn't reach ").or_else(|| line.strip_prefix("It didn\u{2019}t reach ")) {
        // ("It didn't reach it: <why>" names no one.)
        if rest.starts_with("it:") { return None; }
        head(rest)
    } else {
        [" hasn't answered yet", " hasn\u{2019}t answered yet", " can't be reached now", " can\u{2019}t be reached now",
            " is moving to another computer", " is stopped"]
            .iter()
            .find_map(|suffix| line.find(suffix).map(|at| line[..at].to_owned()))?
    };
    let named = named.trim();
    (!named.is_empty() && !named.starts_with("ses_")).then(|| named.to_owned())
}

/// The answer a message waited for, from releases when `send_message` could wait: its reply was
/// "<who> answered:", a blank line, and what they wrote.
fn old_reply(state: &Value) -> Option<Value> {
    if state["status"] != "completed" {
        return None;
    }
    let printed = printed(state);
    let (head, rest) = printed.trim().split_once('\n')?;
    let from = head.trim_end().strip_suffix(" answered:")?.trim().trim_start_matches(['&', '@']).trim();
    let text = rest.trim();
    (!from.is_empty() && !text.is_empty()).then(|| serde_json::json!({ "from": from, "text": text }))
}

fn answer_step(step: &Value) -> bool {
    step["name"].as_str().is_some_and(|name| own(name, "answer_ask"))
        && step["state"]["status"] == "completed"
}

/// Old transcripts and the coding agents' text-only tool adapters carry these facts in the
/// reply. Recognize only our completed tools and our confirmation format, once, on the box.
fn legacy_reply_fields(name: &str, state: &Value) -> (Option<String>, Option<u64>) {
    let tool = ["kuvo_browser_", "mcp__kuvo_browser__"]
        .iter().find_map(|prefix| name.strip_prefix(prefix))
        .or_else(|| kuvo_store::own_tools::tool(name));
    if state["status"] != "completed" { return (None, None); }
    match tool {
        Some("queue_add") => {
            let text = printed(state);
            let number = state["metadata"]["number"].as_u64().or_else(|| {
                let rest = text.trim_start().strip_prefix("Added #")?;
                let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
                digits.parse().ok()
            }).filter(|n| *n > 0);
            (None, number)
        }
        Some("cancel_wake_up") => {
            let text = printed(state);
            let summary = ["summary", "title", "note"].iter()
                .find_map(|field| state["metadata"][field].as_str().filter(|s| !s.trim().is_empty()))
                .or_else(|| {
                    let line = text.lines().next()?.trim().strip_prefix("Canceled")?;
                    if let Some(summary) = line.strip_prefix(": ") { return Some(summary); }
                    let (_, summary) = line.split_once(" (")?;
                    summary.trim_end_matches('.').strip_suffix(')')
                })
                .map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            (summary, None)
        }
        _ => (None, None),
    }
}

/// Describe the request even when call_tool refused it. This is deliberately separate
/// from own_tools::called, which only unwraps tools the wrapper can actually run.
fn lookup_input<'a>(name: &str, input: &'a Value) -> Option<&'a Value> {
    use kuvo_store::own_tools::{CALL, FIND, bare};
    let name = name.strip_prefix("functions.").unwrap_or(name);
    if name == FIND || own(name, FIND) {
        return Some(input);
    }
    if (name == CALL || own(name, CALL)) && bare(input["name"].as_str()?.trim()) == FIND {
        return Some(&input["arguments"]);
    }
    None
}

/// Only a cut query and a readable answer belong under a lookup. Matching definitions
/// are JSON followed by instructions to the agent. Failures have their own error line.
fn lookup_details(input: &Value, state: &Value) -> Value {
    let mut details = serde_json::json!({});
    if let Some(query) = input["query"].as_str()
        && target_line(query).is_some_and(|line| line.encode_utf16().count() > TARGET_LIMIT)
    {
        details["query"] = Value::String(query.trim().to_owned());
    }
    if state["status"] == "completed" {
        let text = printed(state);
        let answer = text.trim();
        if !answer.is_empty() && !answer.starts_with(['[', '{']) {
            details["answer"] = Value::String(answer.to_owned());
        }
    }
    details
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

/// What a step says of what the person answered for it.
fn you_answered(answer: &str) -> Option<&'static str> {
    Some(match answer {
        "once" => "You allowed it once",
        "always" => "You allowed it from now on",
        "reject" => "You didn’t allow it",
        "instead" => "You told it what to do instead",
        "item" => "You picked one from your Vault",
        "typed" => "You typed it in",
        "code" => "You entered the code",
        "page" => "You did it on the page",
        "cannot" => "You couldn’t do it then",
        "form" => "You filled in its form",
        "link" => "You opened its page",
        "declined" => "You turned it down",
        _ => return None,
    })
}

/// A step you didn't allow: `notDone` says what it didn't do, and what its agent wrote for a
/// result goes, since there is none. (Clients from before `notDone` draw a failed one by its
/// `failure`, and any other by its title.)
fn never_ran(step: &mut Value) {
    let words = not_done(step["name"].as_str().unwrap_or_default(), &step["state"]["input"], step["title"].as_str());
    if let Some(state) = step["state"].as_object_mut() {
        state.insert("content".into(), serde_json::json!([]));
        let failed = matches!(state.get("status").and_then(Value::as_str), Some("error" | "failed"));
        if state.remove("error").is_some() || failed {
            state.insert("error".into(), Value::String("You didn’t allow it.".into()));
        }
        if let Some(metadata) = state.get_mut("metadata").and_then(Value::as_object_mut) {
            for printed in ["output", "diff", "filediff", "files"] {
                metadata.remove(printed);
            }
        }
        if failed {
            step["failure"] = serde_json::json!({ "line": words, "reason": "declined", "error": "You didn’t allow it." });
        }
    }
    if step["title"].is_string() {
        step["title"] = Value::String(words.clone());
        step["doing"] = Value::String(words.clone());
    }
    step["notDone"] = Value::String(words);
}

/// What a step you didn't allow didn't do. (A client puts what it was for after it, for the tools
/// whose title it makes itself: "Didn’t run" and the command.)
fn not_done(name: &str, input: &Value, title: Option<&str>) -> String {
    let has = |field: &str| input[field].as_str().is_some_and(|text| !text.trim().is_empty());
    let file = has("filePath") || has("path");
    let own = match name {
        "shell" | "bash" if has("command") => "Didn’t run",
        "shell" | "bash" => "Didn’t run a command",
        "read" if file => "Didn’t read",
        "read" => "Didn’t read a file",
        "edit" | "multiedit" | "patch" | "apply_patch" if file => "Didn’t edit",
        "edit" | "multiedit" | "patch" | "apply_patch" => "Didn’t edit a file",
        "write" if file => "Didn’t write",
        "write" => "Didn’t write a file",
        "webfetch" if has("url") => "Didn’t read",
        "webfetch" => "Didn’t read a web page",
        "websearch" if has("query") => "Didn’t search the web for",
        "websearch" => "Didn’t search the web",
        "grep" if has("pattern") => "Didn’t search for",
        "grep" => "Didn’t search",
        "glob" | "list" | "ls" if has("pattern") || has("path") => "Didn’t list",
        "glob" | "list" | "ls" => "Didn’t list files",
        "task" | "subagent" => "Didn’t ask a subagent",
        "execute" => "Didn’t run code",
        _ => {
            let Some(title) = title.map(str::trim).filter(|title| !title.is_empty()) else {
                return "Didn’t use a tool".to_owned();
            };
            let (first, rest) = title.split_once(' ').unwrap_or((title, ""));
            return match catalog::did_not(first) {
                Some(verb) => format!("Didn’t {verb} {rest}").trim_end().to_owned(),
                // (A service's own words, "Linear · Create issue".)
                None => format!("Not done: {title}"),
            };
        }
    };
    own.to_owned()
}

/// What a tool that asks you and goes on is called once it asked, as it says so itself.
fn asked_words(name: &str, state: &Value) -> Option<String> {
    // (Most settings are changed at once.)
    if state["status"] == "completed" && own(name, "settings_change") && printed(state).contains(crate::bot_turns::ON_A_CARD) {
        return Some("Asked for a change in Settings".to_owned());
    }
    if state["status"] != "completed" || !printed(state).starts_with("Asked the user") {
        return None;
    }
    if own(name, "make_project") {
        let project = state["input"]["name"].as_str().and_then(target_name);
        return Some(project.map_or_else(
            || "Asked to make a project".to_owned(),
            |project| format!("Asked to make the project {project}"),
        ));
    }
    if own(name, "bot_propose") {
        let named = state["input"]["name"].as_str().and_then(target_name);
        return Some(named.map_or_else(|| "Proposed a bot".to_owned(), |name| format!("Proposed the bot {name}")));
    }
    if own(name, "skill_propose") {
        let input = &state["input"];
        let named = |field: &str| input[field].as_str().and_then(target_name);
        return Some(match (named("skill"), named("name")) {
            (Some(skill), _) => format!("Proposed a change to the skill {skill}"),
            (None, Some(name)) => format!("Proposed the skill {name}"),
            _ => "Proposed a skill".to_owned(),
        });
    }
    if own(name, "skill_change") || own(name, "service_change") {
        let thing = if own(name, "skill_change") { "skill" } else { "service" };
        let act = match state["input"]["do"].as_str() {
            Some("update") => "update",
            Some("turn_on") => "turn on",
            Some("turn_off") => "turn off",
            Some("remove") => "remove",
            Some("sign_in") => return Some("Asked to sign in to a service".to_owned()),
            _ => "change",
        };
        return Some(format!("Asked to {act} a {thing}"));
    }
    for (tool, said) in [
        ("skill_add", "Asked to add skills"),
        ("service_add", "Asked to add a service"),
        ("vault_run", "Asked to run a command with vault values"),
        ("browser_sign_in", "Asked to sign in"),
        ("browser_fill", "Asked to fill a field from the vault"),
    ] {
        if own(name, tool) {
            return Some(said.to_owned());
        }
    }
    own(name, "use_limit_reset").then(|| "Asked to use a limit reset".to_owned())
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
        Self(servers)
    }

    fn words(&self, name: &str, input: &Value, metadata: &Value) -> Option<Words> {
        if name.is_empty() || catalog::BUILT_IN.contains(&name) {
            return None;
        }
        if let Some((said, doing)) = catalog::bridge_words(name, metadata) {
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
            && let Some(words) = self.words(tool, input, metadata)
        {
            return Some(words);
        }
        // (A call through call_tool, kept from before its step was saved as the tool it ran.)
        if let Some((called, arguments)) = kuvo_store::own_tools::called(name, input) {
            return self.words(&called, &arguments, metadata);
        }
        if let Some(tool) = kuvo_store::own_tools::tool(name) {
            return Some(own_words(tool, input));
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

const TARGET_LIMIT: usize = 40;

fn target_line(value: &str) -> Option<String> {
    let value = value.strip_prefix(['@', '&']).unwrap_or(value);
    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let address = line.strip_prefix("ses_").is_some_and(|suffix| {
        (1..=60).contains(&suffix.len()) && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    });
    (!line.is_empty() && !address).then_some(line)
}

fn target_name(value: &str) -> Option<String> {
    let line = target_line(value)?;
    if line.encode_utf16().count() <= TARGET_LIMIT {
        return Some(line);
    }
    let mut remaining = TARGET_LIMIT - 1;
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
                let (said, doing) = Servers::new(&json!({})).words($tool, &json!({}), &Value::Null).unwrap();
                assert_eq!(said, $expected);
                assert!(!doing.eq_ignore_ascii_case($tool));
            }
        };
    }

    tool_words!(task_stop, "taskstop", "Stopped a background command");
    tool_words!(task_output, "taskoutput", "Read a background task's output");
    tool_words!(monitor, "monitor", "Watched a background command");
    tool_words!(tool_search, "toolsearch", "Looked up tools");
    tool_words!(find_tools_alone, "kuvo_find_tools", "Looked up Kuvo's tools");
    tool_words!(call_tool_unnamed, "kuvo_call_tool", "Used Kuvo's tools");

    #[test]
    fn a_step_you_didnt_allow_never_says_it_ran() {
        let said = |name: &str, input: Value, title: Option<&str>| not_done(name, &input, title);
        assert_eq!(said("shell", json!({"command":"rm -rf build"}), None), "Didn’t run");
        assert_eq!(said("shell", json!({}), None), "Didn’t run a command");
        assert_eq!(said("write", json!({"path":"a.txt"}), None), "Didn’t write");
        assert_eq!(said("kuvo_vault_run", json!({}), Some("Ran a command with vault values")), "Didn’t run a command with vault values");
        assert_eq!(said("linear_create", json!({}), Some("Linear · Create issue")), "Not done: Linear · Create issue");
        assert_eq!(said("strange", json!({}), None), "Didn’t use a tool");
        // Failed or finished, by its agent's own account: neither's result is shown.
        for (status, extra) in [("completed", json!({})), ("error", json!({"error":{"message":"The user rejected it"}}))] {
            let mut step = json!({"type":"tool","id":"t","name":"shell","state":{"status":status,"input":{"command":"rm -rf build"},
                "content":[{"type":"text","text":"ok"}],"metadata":{"output":"ok"}}});
            if let Some(error) = extra.get("error") { step["state"]["error"] = error.clone(); }
            never_ran(&mut step);
            assert_eq!(step["notDone"], "Didn’t run");
            assert_eq!(printed(&step["state"]), "");
            assert!(step["state"]["metadata"].get("output").is_none());
            assert!(!step.to_string().contains("rejected"));
            assert_eq!(step["failure"].is_object(), status == "error");
        }
    }

    /// Every word a step's title starts with has its "Didn’t", or is a service's name.
    #[test]
    fn every_verb_a_step_starts_with_can_be_said_undone() {
        for (tool, said, _) in catalog::BRIDGE {
            let first = said.split(' ').next().unwrap();
            assert!(catalog::did_not(first).is_some(), "{tool}: {said}");
        }
    }

    /// Kuvo's find_tools is worded as a lookup; a tool run through call_tool as a direct call to it.
    #[test]
    fn a_tool_found_and_run_through_kuvos_pair_is_worded_as_itself() {
        let servers = Servers::new(&json!({}));
        let said = |name: &str, input: Value| servers.words(name, &input, &Value::Null).unwrap().0.into_owned();
        assert_eq!(said("kuvo_find_tools", json!({"query":"label"})), "Looked up Kuvo's tools · label");
        let added = json!({"name":"queue_add","arguments":{"title":"Check the build"}});
        assert_eq!(said("kuvo_call_tool", added.clone()), said("kuvo_queue_add", json!({"title":"Check the build"})));
        assert_eq!(said("mcp__kuvo__call_tool", added), "Added “Check the build” to the Work Queue");
    }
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
            let (said, doing) = servers.words(name, &json!({}), &Value::Null).unwrap();
            assert_eq!(said, expected, "{name}");
            assert_eq!(doing, active, "{name}");
            assert!(!said.eq_ignore_ascii_case(name), "{name}");
        }
        assert_eq!(
            servers
                .words("taskstop", &Value::Null, &json!({"task_type":"local_agent"}))
                .unwrap()
                .0,
            "Stopped a subagent"
        );
        assert_eq!(
            servers
                .words("mcp__example__get_item", &json!({}), &Value::Null)
                .unwrap()
                .0,
            "Example · Get item"
        );
    }

    #[test]
    fn kuvos_own_tools_have_their_words_by_the_new_name_and_the_old() {
        let servers = Servers::new(&json!({}));
        for name in ["kuvo_set_job", "mcp__kuvo__set_job", "kuvo-browser_set_job", "mcp__kuvo-browser__set_job"] {
            assert_eq!(servers.words(name, &json!({}), &Value::Null).unwrap().0, "Updated its job", "{name}");
        }
    }

    #[test]
    fn historical_command_ask_has_current_words() {
        let (said, doing) = Servers::new(&json!({}))
            .words("kuvo-browser_sandbox_ask", &json!({}), &Value::Null)
            .unwrap();
        assert_eq!(said, "Asked to run a command");
        assert!(!doing.to_lowercase().contains("sandbox"));
    }
}

#[cfg(test)]
mod send_result_tests {
    use serde_json::json;

    // A command stopped while it ran (#5594): opened, it shows the last it printed, with "stopped"
    // on its row; one that printed nothing says it stopped, and one that failed says why.
    #[tokio::test]
    async fn a_stopped_command_shows_the_last_it_printed() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let shell = |id: &str, error: serde_json::Value, output: Option<&str>| {
            let mut state = json!({"status":"error","input":{"command":"npm test"},"error":error,
                "content":[{"type":"text","text":"Stopped."}]});
            if let Some(output) = output {
                state["metadata"] = json!({"output": output});
            }
            json!({"type":"tool","id":id,"name":"shell","state":state})
        };
        let stopped = json!({"type":"aborted","message":"Stopped."});
        let rows = engine.shown_rows("ses_stopped", vec![json!({
            "type":"assistant","id":"msg_stopped","content":[
                shell("call_1", stopped.clone(), Some("1 passed\n2 passed\n")),
                shell("call_2", stopped, None),
                shell("call_3", json!({"type":"tool","message":"exit code 2"}), Some("1 failed\n")),
            ]
        })]).await;
        let failure = |n: usize| rows[0]["content"][n]["failure"].clone();
        assert_eq!(failure(0)["reason"], "stopped");
        assert_eq!(failure(0)["error"], "1 passed\n2 passed\n");
        assert_eq!((failure(1)["reason"].clone(), failure(1)["error"].clone()), (json!("stopped"), json!("Stopped.")));
        assert_eq!(failure(2)["error"], "exit code 2");
    }

    // An integration's step that failed names the integration by its id, whatever its error says,
    // so a client can ask its computer how that integration's sign-in stands there. One that went
    // through, and another server's tool, name none.
    #[tokio::test]
    async fn a_failed_integration_step_names_its_integration() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let call = json!({"integration":"linear","tool":"search","arguments":{"query":"sign in"}});
        let step = |id: &str, name: &str, status: &str, input: &serde_json::Value| {
            let mut state = json!({"status":status,"input":input,"content":[{"type":"text","text":"Any words."}]});
            if status == "error" { state["error"] = json!("Any words."); }
            json!({"type":"tool","id":id,"name":name,"state":state})
        };
        let rows = engine.shown_rows("ses_calls", vec![json!({
            "type":"assistant","id":"msg_calls","content":[
                step("call_1", "mcp__kuvo__integration_call", "error", &call),
                step("call_2", "kuvo_integration_notion__fetch", "error", &json!({})),
                step("call_3", "mcp__kuvo__integration_call", "completed", &call),
                step("call_4", "mcp__linear__search", "error", &call),
            ]
        })]).await;
        let named = |n: usize| rows[0]["content"][n].get("integration").cloned();
        assert_eq!((named(0), named(1)), (Some(json!("linear")), Some(json!("notion"))));
        assert_eq!((named(2), named(3)), (None, None));
    }

    // A saved Codex tool step whose harness added its schema to the refusal.
    // The actual conversation projection is what the desktop reads.
    #[tokio::test]
    async fn refused_send_names_the_target_without_the_tool_schema() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let rows = engine.shown_rows("ses_sender", vec![json!({
            "type":"assistant","id":"msg_sender","content":[{
                "type":"tool","id":"call_1","name":"mcp__kuvo-browser__send_message",
                "state":{"status":"error","input":{"to":"Planning","message":"Check it"},
                    "error":"Say what to write (text). Schema: {\"required\":[\"text\"]}",
                    "metadata":{"output":"Schema: tool developer words"}}
            },{
                "type":"tool","id":"call_2","name":"mcp__kuvo-browser__send_message",
                "state":{"status":"error","input":{"to":"Planning","text":"Check it"},
                    "error":"The tool connection was interrupted. Schema: developer words"}
            }]
        })]).await;
        let step = &rows[0]["content"][0];
        assert_eq!(step["sendResult"], json!({"outcome":"refused","target":"Planning","words":"It had no text."}));
        assert!(step["failure"].is_null());
        assert_eq!(step["state"]["error"], "It had no text.");
        assert!(!step.to_string().contains("Schema:"));
        let uncertain = &rows[0]["content"][1];
        assert_eq!(uncertain["sendResult"], json!({
            "outcome":"sent","target":"Planning","words":"Its delivery couldn't be confirmed.","unconfirmed":true
        }));
        assert!(uncertain["failure"].is_null());
        assert!(!uncertain.to_string().contains("Schema:"));
    }

    // A message from a release when `send_message` could wait: its answer named on the step, so a
    // client never reads it from the reply (#5196). One that only went names none.
    #[tokio::test]
    async fn an_old_waited_message_names_its_answer() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let send = |id: &str, said: &str| json!({
            "type":"tool","id":id,"name":"kuvo-browser_send_message",
            "state":{"status":"completed","input":{"to":"&Release helper (ses_rel)","wait":true,"text":"Green?"},
                "content":[{"type":"text","text":said}]}
        });
        let rows = engine.shown_rows("ses_sender", vec![json!({
            "type":"assistant","id":"msg_sender","content":[
                send("call_1", "Release helper answered:\n\nGreen on macOS and Linux."),
                send("call_2", "Sent to Release helper. Its answer, if it writes one, comes to you as a message."),
            ]
        })]).await;
        assert_eq!(rows[0]["content"][0]["sendReply"], json!({"from":"Release helper","text":"Green on macOS and Linux."}));
        assert!(rows[0]["content"][1].get("sendReply").is_none());
    }

    // A message from before this box kept how each went, sent to a session's address: named as
    // this box's reply then named them, whole however many dots (#988), never as the address
    // (#5196). One the reply doesn't name keeps the call's own words.
    #[tokio::test]
    async fn an_old_message_names_who_it_went_to() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let name = "Rust box 7.2c: updates, install, uninstall (Codex)";
        let send = |id: &str, status: &str, said: &str, to: &str| {
            let mut step = json!({
                "type":"tool","id":id,"name":"kuvo-browser_send_message",
                "state":{"status":status,"input":{"to":to,"text":"Ready?"},
                    "content":[{"type":"text","text":said}]}
            });
            if status == "error" { step["state"]["error"] = json!(said); }
            step
        };
        let rows = engine.shown_rows("ses_sender", vec![json!({
            "type":"assistant","id":"msg_sender","content":[
                send("call_1", "completed", &format!("Sent to {name}. Its answer, if it writes one, comes to you as a message."), "ses_rb72"),
                send("call_2", "completed", &format!("On its way to {name} on Studio. Its answer, if it writes one, comes to you as a message."), "ses_rb72"),
                send("call_3", "completed", &format!("Delivered to {name}."), "ses_rb72"),
                send("call_4", "error", &format!("It didn't reach {name}."), "ses_rb72"),
                send("call_5", "completed", "Done.", "&Mira"),
            ]
        })]).await;
        let content = &rows[0]["content"];
        for at in 0..4 {
            assert_eq!(content[at]["sendResult"]["target"], name, "{at}: {}", content[at]["sendResult"]);
        }
        assert_eq!(content[4]["sendResult"]["target"], "&Mira");
    }

    // A wake-up's step says when it's due as a time, so a client never reads it from the reply
    // (#5196): one scheduled now, one repeating, and one from `kuvo-wake` in a coding agent.
    #[tokio::test]
    async fn a_scheduled_wake_up_says_when_it_is_due() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let step = |id: &str, name: &str, status: &str, said: &str| json!({
            "type":"tool","id":id,"name":name,
            "state":{"status":status,"input":{"when":"+2h","note":"Check CI"},
                "content":[{"type":"text","text":said}]}
        });
        let rows = engine.shown_rows("ses_waker", vec![json!({
            "type":"assistant","id":"msg_waker","content":[
                step("call_1", "kuvo-browser_schedule_wake_up", "completed", "Scheduled 1794657200-a3f9 for today at 19:30 (+03:00)."),
                step("call_2", "kuvo-browser_schedule_wake_up", "completed", "Scheduled 1794657200-a3f9-1d for today at 19:30, then every 1d until canceled."),
                step("call_3", "mcp__kuvo-browser__schedule_wake_up", "completed", "Scheduled 1794657200-k2 for today at 19:30."),
                step("call_4", "kuvo-browser_schedule_wake_up", "error", "That's not in the future."),
                step("call_5", "other_schedule_wake_up", "completed", "Scheduled 1794657200-a3f9 for today."),
            ]
        })]).await;
        let content = &rows[0]["content"];
        for at in 0..3 {
            assert_eq!(content[at]["wakeAt"], json!(1_794_657_200_000_i64), "{at}");
        }
        assert!(content[3].get("wakeAt").is_none(), "none for one that failed");
        assert!(content[4].get("wakeAt").is_none(), "only this box's own tool");
    }

    #[tokio::test]
    async fn tool_lookup_keeps_the_whole_query_only_when_the_title_cut_it() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        for (query, shown) in [
            ("a".repeat(40), "a".repeat(40)),
            ("b".repeat(41), format!("{}…", "b".repeat(39))),
            ("c".repeat(90), format!("{}…", "c".repeat(39))),
            ("d".repeat(91), format!("{}…", "d".repeat(39))),
            ("🔎".repeat(21), format!("{}…", "🔎".repeat(19))),
        ] {
            let step = |name: &str, input: serde_json::Value| json!({
                "type":"tool","id":name,"name":name,
                "state":{"status":"completed","input":input,
                    "content":[{"type":"text","text":r#"[{"name":"queue_labels"}]"#}]}
            });
            let rows = engine.shown_rows("ses_lookup", vec![json!({
                "type":"assistant","id":"msg_lookup","content":[
                    step("kuvo_find_tools", json!({"query":query})),
                    step("mcp__kuvo__call_tool", json!({"name":"find_tools","arguments":{"query":query}})),
                ]
            })]).await;
            for part in rows[0]["content"].as_array().unwrap() {
                assert_eq!(part["title"], format!("Looked up Kuvo's tools · {shown}"));
                assert_eq!(part["doing"], format!("Looking up Kuvo's tools · {shown}"));
                let detail = if query == shown { json!({}) } else { json!({"query":query}) };
                assert_eq!(part["state"]["toolLookup"], detail);
            }
        }
    }

    #[tokio::test]
    async fn tool_lookup_keeps_readable_answers_and_wrapped_refusals() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let miss = "None of Kuvo's tools matches \"xyz\". They are: queue_labels.";
        let list = "queue_labels: Lists labels.";
        let refusal = "Kuvo has no tool named find_tools for this conversation. find_tools lists them.";
        let rows = engine.shown_rows("ses_lookup", vec![json!({
            "type":"assistant","id":"msg_lookup","content":[
                {"type":"tool","id":"a","name":"mcp__kuvo__find_tools","state":{"status":"completed","input":{"query":"xyz"},"content":[{"type":"text","text":miss}]}},
                {"type":"tool","id":"b","name":"kuvo_find_tools","state":{"status":"completed","input":{},"content":[{"type":"text","text":list}]}},
                {"type":"tool","id":"c","name":"kuvo_call_tool","state":{"status":"error","input":{"name":"find_tools","arguments":{"query":"labels"}},"error":refusal}},
                {"type":"tool","id":"d","name":"other_call_tool","state":{"status":"completed","input":{"name":"find_tools"}}}
            ]
        })]).await;
        let content = &rows[0]["content"];
        assert_eq!(content[2]["title"], "Looked up Kuvo's tools · labels");
        assert_eq!(content[2]["failure"]["line"], "Looked up Kuvo's tools · labels · failed");
        assert_eq!(content[2]["failure"]["error"], refusal);
        assert_eq!(content[2]["state"]["toolLookup"], json!({}));
        assert_eq!(content[0]["state"]["toolLookup"], json!({"answer":miss}));
        assert_eq!(content[1]["state"]["toolLookup"], json!({"answer":list}));
        assert!(content[3]["state"].get("toolLookup").is_none());
    }

    /// A project only asked for isn't said to be made.
    #[tokio::test]
    async fn a_step_that_asked_you_says_so_until_its_done() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let step = |id: &str, name: &str, said: &str| json!({
            "type":"tool","id":id,"name":name,
            "state":{"status":"completed","input":{"name":"Tidepool"},"content":[{"type":"text","text":said}]}
        });
        let rows = engine.shown_rows("ses_asks", vec![json!({
            "type":"assistant","id":"msg_asks","content":[
                step("call_1", "mcp__kuvo__make_project", "Asked the user, on a card in this conversation."),
                step("call_2", "mcp__kuvo__make_project", "Made Tidepool at ~/Projects/tidepool."),
                step("call_3", "kuvo_use_limit_reset", "Asked the user to use one of Codex's resets."),
                step("call_4", "kuvo_vault_run", "Asked the user, who hasn't answered yet: nothing was done."),
                step("call_5", "kuvo_browser_sign_in", "Asked the user, who hasn't answered yet: nothing was done."),
                step("call_6", "mcp__kuvo__settings_change", &format!("Keep awake is for the user to decide: asked them, {}. Nothing is changed yet.", crate::bot_turns::ON_A_CARD)),
                step("call_7", "mcp__kuvo__settings_change", "Keep awake: it was off, and is now on."),
            ]
        })]).await;
        let titles: Vec<_> = rows[0]["content"].as_array().unwrap().iter().map(|step| step["title"].as_str().unwrap()).collect();
        assert_eq!(titles, ["Asked to make the project Tidepool", "Made the project Tidepool", "Asked to use a limit reset", "Asked to run a command with vault values", "Asked to sign in", "Asked for a change in Settings", "Changed Kuvo's settings"]);
    }

    #[tokio::test]
    async fn completed_queue_add_and_cancel_wake_up_steps_tell_their_result() {
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::new(home.path().to_owned(), Default::default()).unwrap();
        let step = |id: &str, name: &str, status: &str, said: &str| json!({
            "type":"tool","id":id,"name":name,
            "state":{"status":status,"content":[{"type":"text","text":said}]}
        });
        let rows = engine.shown_rows("ses_waker", vec![json!({
            "type":"assistant","id":"msg_waker","content":[
                step("call_1", "kuvo-browser_queue_add", "completed", "Added #92 \"Check #77\" as Todo. Refer to it as #92."),
                step("call_2", "mcp__kuvo-browser__cancel_wake_up", "completed", "Canceled 1234567890-AbCd12 (Check CI (release))."),
                step("call_3", "kuvo-browser_queue_add", "completed", "Added \"Check #77\" as Todo. It has no number yet."),
                step("call_4", "kuvo-browser_queue_add", "error", "Added #92"),
                step("call_5", "other_queue_add", "completed", "Added #92"),
                step("call_6", "kuvo-browser_cancel_wake_up", "completed", "Canceled 1234567890-AbCd12."),
                // (By the server's name now, as well as by its old one.)
                step("call_7", "kuvo_queue_add", "completed", "Added #93 \"Check #78\" as Todo. Refer to it as #93."),
                step("call_8", "mcp__kuvo__cancel_wake_up", "completed", "Canceled 1234567890-AbCd13 (Check CI (beta))."),
            ]
        })]).await;
        let content = &rows[0]["content"];
        assert_eq!(content[0]["queueNumber"], json!(92));
        assert_eq!(content[1]["cancelSummary"], json!("Check CI (release)"));
        for at in 2..5 {
            assert!(content[at].get("queueNumber").is_none(), "{at}");
        }
        assert!(content[5].get("cancelSummary").is_none());
        assert_eq!(content[6]["queueNumber"], json!(93));
        assert_eq!(content[7]["cancelSummary"], json!("Check CI (beta)"));
    }

}
