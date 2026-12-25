//! What a tool step shows a person when it's opened, for a tool that isn't the engine's own: only
//! what a person would say, never ids, flags or an answer that says nothing.

use serde_json::Value;

/// Human-only content shown when a Kuvo or MCP tool step is opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub primary: String,
    pub secondary: Option<String>,
}

/// Whether `name` is one of the coding engine's built-in tools (whose labels and outputs/diffs
/// are defined by `protocol/vectors/tool-steps.json` in [`crate::entries`]).
pub fn is_engine_tool(name: &str) -> bool {
    matches!(
        name,
        "shell"
            | "bash"
            | "read"
            | "edit"
            | "multiedit"
            | "patch"
            | "apply_patch"
            | "write"
            | "grep"
            | "glob"
            | "list"
            | "ls"
            | "webfetch"
            | "websearch"
            | "task"
            | "subagent"
            | "execute"
            | "skill"
            | "question"
            | "codesearch"
            | "lsp"
            | "batch"
            | "plan_enter"
            | "plan_exit"
            | "context"
            | "invalid"
            | "todowrite"
            | "todoread"
    )
}

/// Strips the `kuvo_` (or older `kuvo-browser_`) MCP prefix when matching known Kuvo tools.
pub fn kuvo_tool_name(name: &str) -> &str {
    crate::own_tools::tool(name).unwrap_or(name)
}

/// Joins text blocks from `state.content`.
pub fn printed(state: &Value) -> String {
    let blocks = state
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let texts: Vec<&str> = blocks
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    texts.join("\n")
}

/// Human-only details shown when a non-engine tool step is opened.
pub fn note(name: &str, state: &Value) -> Option<Note> {
    if is_engine_tool(name) || crate::own_tools::is(name, "show_file") {
        return None;
    }
    let status = state.get("status").and_then(Value::as_str).unwrap_or("");
    if matches!(status, "running" | "streaming" | "pending") {
        return None;
    }
    let input = state.get("input").unwrap_or(&Value::Null);
    if let Some(lookup) = state["toolLookup"].as_object() {
        let query = lookup.get("query").and_then(Value::as_str);
        let answer = lookup.get("answer").and_then(Value::as_str);
        return Some(Note {
            primary: query.or(answer)?.to_owned(),
            secondary: query.and(answer).map(str::to_owned),
        });
    }
    match kuvo_tool_name(name) {
        "send_message" => note_from_fields(input, &["text", "message", "body", "content"]),
        "queue_update" => note_from_fields(input, &["note", "progress_note", "progressNote", "body", "comment", "description"]),
        "queue_add" => note_from_fields(input, &["body", "description", "note"]),
        "queue_hand" => note_from_fields(input, &["note", "message", "reason"]),
        "queue_remove" | "queue_show" | "queue_list" => None,
        "schedule_wake_up" => note_schedule_wake_up(input),
        "cancel_wake_up" => None,
        "user_at_computer" => note_from_fields(input, &["wake_when_back"]),
        "watch_for_change" => note_watch(input),
        "settings_change" | "move_session" => note_from_fields(input, &["why", "reason"]),
        "report_problem" => note_from_fields(input, &["what"]),
        "notify_user" => note_from_fields(input, &["body", "message", "text", "note"]),
        "read_conversation" => None,
        "start_session" => note_from_fields(input, &["prompt", "message", "text", "task"]),
        "stop_session" | "stop_command" | "compact_session" | "switch_model" | "resume_session" | "list_sessions" | "list_agents" | "list_wake_ups"
        | "settings_read" | "computers_read" | "list_models" | "list_projects" | "plan_limits" | "use_limit_reset" | "queue_labels"
        | "vault_items" => None,
        _ => note_unknown(state, input),
    }
}

fn note_schedule_wake_up(input: &Value) -> Option<Note> {
    let note = first_text_field(input, &["note", "message"])?;
    // Don't open if the entire note is already displayed verbatim on the closed row.
    if input.get("summary").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).is_none() {
        if let Some(summary) = wake_summary(input) {
            if summary == note {
                return None;
            }
        }
    }
    Some(Note { primary: note, secondary: None })
}

fn note_watch(input: &Value) -> Option<Note> {
    let note = first_text_field(input, &["note", "check", "prompt"])?;
    if first_short_field(input, &["summary", "title"]).as_deref() == Some(note.as_str()) {
        return None;
    }
    Some(Note { primary: note, secondary: None })
}

fn note_from_fields(input: &Value, fields: &[&str]) -> Option<Note> {
    first_text_field(input, fields).map(|primary| Note { primary, secondary: None })
}

/// Summarizes an unknown or third-party MCP tool when opened:
/// main text argument + main text result only, never a key/value dump or raw JSON blob.
fn note_unknown(state: &Value, input: &Value) -> Option<Note> {
    let short_arg = pick_short_arg(input);
    let arg = pick_main_text_arg(input, short_arg.as_deref());
    let status = state.get("status").and_then(Value::as_str).unwrap_or("");
    let result = if status == "failed" || status == "error" {
        None
    } else {
        pick_main_text_result(state, short_arg.as_deref(), arg.as_deref())
    };
    match (arg, result) {
        (Some(primary), secondary) => Some(Note { primary, secondary }),
        (None, Some(primary)) => Some(Note { primary, secondary: None }),
        (None, None) => None,
    }
}

/// Priority keys for a closed row's single short argument on unknown tools.
const SHORT_ARG_KEYS: &[&str] = &[
    "title", "name", "subject", "summary", "query", "q", "search", "url", "repo", "repository",
    "project", "channel", "branch", "path", "file", "target", "to", "label", "team", "topic",
    "issue", "pr", "command",
];

/// Priority keys for an opened row's main human text argument on unknown tools.
const LONG_ARG_KEYS: &[&str] = &[
    "description", "body", "text", "content", "message", "note", "prompt", "comment", "details",
    "markdown", "instructions", "reason", "summary", "query",
];

pub fn pick_short_arg(input: &Value) -> Option<String> {
    let map = input.as_object()?;
    for key in SHORT_ARG_KEYS {
        if let Some(val) = map.get(*key).and_then(Value::as_str) {
            if let Some(clean) = clean_short_value(val) {
                return Some(clean);
            }
        }
    }
    for (key, val) in map {
        if is_internal_key(key) {
            continue;
        }
        if let Some(val) = val.as_str() {
            if let Some(clean) = clean_short_value(val) {
                return Some(clean);
            }
        }
    }
    None
}

fn pick_main_text_arg(input: &Value, short_arg: Option<&str>) -> Option<String> {
    let map = input.as_object()?;
    for key in LONG_ARG_KEYS {
        if let Some(val) = map.get(*key).and_then(Value::as_str) {
            if let Some(clean) = clean_long_value(val) {
                if short_arg != Some(clean.as_str()) {
                    return Some(clean);
                }
            }
        }
    }
    // Fallback: longest non-ID, non-JSON human string argument not already shown on the closed row.
    map.iter()
        .filter(|(key, _)| !is_internal_key(key))
        .filter_map(|(_, val)| val.as_str().and_then(clean_long_value))
        .filter(|val| short_arg != Some(val.as_str()))
        .filter(|val| val.contains(char::is_whitespace) || val.chars().count() > 24)
        .max_by_key(|val| val.chars().count())
}

fn pick_main_text_result(state: &Value, short_arg: Option<&str>, main_arg: Option<&str>) -> Option<String> {
    let raw = printed(state);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // If an MCP tool returned raw JSON, pull out a single human text field rather than dumping JSON.
    let candidate = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        extract_human_from_json(trimmed)?
    } else {
        let kept: Vec<&str> = trimmed
            .lines()
            .map(str::trim_end)
            .filter(|line| {
                let t = line.trim();
                !is_internal_id(t) && !is_confirmation(t)
            })
            .collect();
        kept.join("\n").trim().to_owned()
    };
    if candidate.is_empty()
        || is_confirmation(&candidate)
        || is_internal_id(&candidate)
        || short_arg == Some(candidate.as_str())
        || main_arg == Some(candidate.as_str())
    {
        return None;
    }
    Some(strip_parenthetical_ids(&candidate))
}

fn extract_human_from_json(raw: &str) -> Option<String> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let obj = value.as_object()?;
    for key in ["message", "summary", "text", "content", "result", "description", "title", "url"] {
        if let Some(val) = obj.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !is_internal_id(trimmed) && !is_confirmation(trimmed) {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn clean_short_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\n')
        || trimmed.chars().count() < 2
        || trimmed.chars().count() > 90
        || looks_like_json(trimmed)
        || is_flag_word(trimmed)
        || is_internal_id(trimmed)
    {
        return None;
    }
    let cleaned = strip_parenthetical_ids(trimmed);
    (!cleaned.is_empty() && !is_internal_id(&cleaned)).then_some(cleaned)
}

fn clean_long_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || looks_like_json(trimmed) || is_flag_word(trimmed) || is_internal_id(trimmed) {
        return None;
    }
    Some(trimmed.to_owned())
}

pub fn wake_summary(input: &Value) -> Option<String> {
    first_short_field(input, &["summary", "title"]).or_else(|| {
        first_text_field(input, &["note", "message"])
            .map(|note| single_line_excerpt(&note, 80))
            .filter(|line| !line.is_empty())
    })
}

/// Whether `value` looks like an internal/machine identifier that should never be shown to users.
pub fn is_internal_id(value: &str) -> bool {
    let s = value.trim();
    if s.is_empty() || s.contains(char::is_whitespace) {
        return false;
    }
    // Known Kuvo & MCP prefixes (`ses_…`, `wake_…`, `wqi_…`, `req_…`, `call_…`, etc.).
    const PREFIXES: &[&str] = &[
        "ses_", "wake_", "msg_", "prt_", "wqi_", "bot_", "grp_", "lbl_", "key_", "art_", "per_",
        "req_", "sh_", "job_", "ask_", "call_", "toolu_", "tool_", "fc_", "tsk_", "run_", "evt_",
        "chk_", "usr_", "org_", "proj_", "conv_", "item_", "id_",
    ];
    if PREFIXES.iter().any(|p| s.starts_with(p) && s.len() > p.len()) {
        return true;
    }
    // `kuvo-wake` IDs: `<10-digit-epoch>-<alnum>`.
    if let Some((left, right)) = s.split_once('-') {
        if left.len() == 10
            && left.chars().all(|c| c.is_ascii_digit())
            && !right.is_empty()
            && right.chars().all(|c| c.is_ascii_alphanumeric())
        {
            return true;
        }
    }
    // Standard UUID (`8-4-4-4-12` hex).
    if s.len() == 36 {
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() == 5
            && [8, 4, 4, 4, 12]
                .iter()
                .zip(&parts)
                .all(|(len, part)| part.len() == *len && part.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return true;
        }
    }
    // Long pure-hex token (>= 12 chars) or opaque mixed alnum token (>= 16 chars with digits).
    if s.len() >= 12 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    if s.len() >= 16
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars().any(|c| c.is_ascii_alphabetic())
        && !s.contains('.')
        && !s.contains('/')
    {
        return true;
    }
    // Bare long numeric ID (5+ digits without `#`).
    if s.len() >= 5 && s.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    false
}

fn is_internal_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "id" | "session"
            | "session_id"
            | "sessionid"
            | "request_id"
            | "requestid"
            | "call_id"
            | "callid"
            | "token"
            | "cursor"
            | "offset"
            | "limit"
            | "page"
            | "wait"
            | "timeout"
            | "format"
            | "encoding"
            | "computer"
            | "computer_key"
            | "computerkey"
            | "box"
            | "ref"
            | "hash"
            | "sha"
            | "uuid"
            | "key"
            | "cancelkey"
            | "cancel_key"
    ) || lower.ends_with("_id")
        || lower.ends_with("_key")
        || lower.ends_with("_token")
        || (key.len() > 2 && (key.ends_with("Id") || key.ends_with("ID") || key.ends_with("Key")))
}

pub fn is_flag_word(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "true" | "false" | "yes" | "no" | "null" | "none" | "default" | "auto" | "ok"
    )
}

pub fn looks_like_json(s: &str) -> bool {
    (s.starts_with('{') && s.ends_with('}')) || (s.starts_with('[') && s.ends_with(']'))
}

/// Boilerplate confirmations that add no human information once the step succeeded.
pub fn is_confirmation(text: &str) -> bool {
    let t = text.trim().trim_end_matches('.');
    if t.is_empty() {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "ok" | "done" | "success" | "succeeded" | "delivered" | "sent" | "saved" | "queued"
            | "scheduled" | "canceled" | "cancelled" | "updated" | "deleted" | "removed" | "true"
    ) {
        return true;
    }
    if t.lines().count() == 1 {
        for prefix in [
            "delivered to ",
            "message delivered",
            "message sent",
            "scheduled ",
            "canceled ",
            "cancelled ",
            "updated #",
            "removed #",
            "deleted #",
        ] {
            if lower.starts_with(prefix) {
                return true;
            }
        }
    }
    false
}

/// Removes parenthetical internal IDs such as `" (ses_1ac77df1a001YU3j)"` or `" [wake_4b19]"`.
pub fn strip_parenthetical_ids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find(['(', '[']) {
        let close_char = if rest.as_bytes()[open] == b'(' { ')' } else { ']' };
        if let Some(rel_close) = rest[open + 1..].find(close_char) {
            let inside = rest[open + 1..open + 1 + rel_close].trim();
            if is_internal_id(inside) {
                out.push_str(rest[..open].trim_end());
                rest = &rest[open + 1 + rel_close + 1..];
                continue;
            }
        }
        out.push_str(&rest[..open + 1]);
        rest = &rest[open + 1..];
    }
    out.push_str(rest);
    out.trim().to_owned()
}

pub fn first_text_field(input: &Value, fields: &[&str]) -> Option<String> {
    fields.iter().find_map(|field| {
        let val = input.get(*field).and_then(Value::as_str)?.trim();
        (!val.is_empty() && !is_internal_id(val)).then(|| val.to_owned())
    })
}

pub fn first_short_field(input: &Value, fields: &[&str]) -> Option<String> {
    fields.iter().find_map(|field| {
        let val = input.get(*field).and_then(Value::as_str)?.trim();
        (!val.is_empty() && !is_internal_id(val)).then(|| single_line_excerpt(val, 80))
    })
}

pub fn single_line_excerpt(text: &str, max_chars: usize) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let count = line.chars().count();
    if count <= max_chars {
        line.to_owned()
    } else {
        let cut: String = line.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}
