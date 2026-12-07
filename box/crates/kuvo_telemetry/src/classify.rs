//! What the box knows, put into the list's words. Each reads its input here, on the computer,
//! and gives back only a word of a fixed list: the input itself never leaves.

use crate::catalog::{Agent, Cause, IntegrationName, NotificationKind, Provider, ToolKind};

pub fn agent(name: &str) -> Option<Agent> {
    name.parse().ok()
}

/// A provider by its id, `custom` for one you added yourself.
pub fn provider(id: &str) -> Provider {
    let id = id.to_ascii_lowercase();
    let known = match id.as_str() {
        "google-vertex" | "gemini" | "antigravity" => "google",
        "chatgpt" | "codex" => "openai",
        "claude" => "anthropic",
        "grok" => "xai",
        "opencode-agent" | "opencode-go" | "opencode-zen" => "opencode",
        "amazon-bedrock" => "amazon_bedrock",
        "azure-openai" => "azure",
        "github-copilot" | "copilot" => "github_copilot",
        "moonshotai" | "kimi" => "moonshot",
        "z-ai" | "zhipuai" => "zai",
        "alibaba-cn" | "qwen" => "alibaba",
        "lm-studio" => "lmstudio",
        other => other,
    };
    known.parse().unwrap_or(Provider::Custom)
}

/// A notice by its category (PROTOCOL.md, "Notifications"): what it was, when it was sent and
/// when you click it (the box names it in the notice's `data.analyticsKind` for the app).
pub fn notification(category: &str) -> NotificationKind {
    match category {
        "finished" => NotificationKind::TurnDone,
        "permission" | "blocked" => NotificationKind::NeedsYou,
        "question" | "ask" => NotificationKind::Ask,
        "usage" => NotificationKind::Limit,
        "report" => NotificationKind::Bot,
        _ => NotificationKind::Other,
    }
}

/// A tool by the name the box gives its calls.
pub fn tool(name: &str) -> ToolKind {
    let name = name.to_ascii_lowercase();
    if name.starts_with("kuvo-browser") || name.starts_with("kuvo_browser_") || name.starts_with("browser_") {
        return ToolKind::Browser;
    }
    if name.starts_with("kuvo_") || name.starts_with("kuvo-") {
        return ToolKind::Kuvo;
    }
    if name.starts_with("mcp__") || name.contains("__") {
        return ToolKind::Mcp;
    }
    match name.as_str() {
        "bash" | "shell" | "exec" | "exec_command" | "local_shell" | "run_terminal_cmd" => ToolKind::Shell,
        "read" | "read_file" | "view" => ToolKind::Read,
        "write" | "write_file" | "create" => ToolKind::Write,
        "edit" | "multiedit" | "patch" | "apply_patch" | "str_replace" | "file_change" => ToolKind::Edit,
        "glob" | "grep" | "search" | "codesearch" | "find" | "file_search" => ToolKind::Search,
        "list" | "ls" | "list_dir" => ToolKind::List,
        "webfetch" | "web_fetch" | "fetch" => ToolKind::WebFetch,
        "websearch" | "web_search" => ToolKind::WebSearch,
        "task" | "agent" | "subagent" | "spawn_agent" => ToolKind::Subagent,
        "todowrite" | "todoread" | "todo" | "update_plan" => ToolKind::Todo,
        "question" | "ask" | "askuserquestion" => ToolKind::Ask,
        "plan" | "exitplanmode" | "plan_enter" | "plan_exit" => ToolKind::Plan,
        "notebookedit" | "notebook" => ToolKind::Notebook,
        "image" | "view_image" | "image_generation" => ToolKind::Image,
        _ => ToolKind::Other,
    }
}

/// An integration or MCP server by its name; anything not on the list is `custom`.
pub fn integration(name: &str) -> IntegrationName {
    let name = name.to_ascii_lowercase().replace(['-', ' '], "_");
    let name = name.strip_suffix("_mcp").unwrap_or(&name);
    match name {
        "google_calendar" | "gcal" | "calendar" => IntegrationName::GoogleCalendar,
        "google_drive" | "gdrive" | "drive" => IntegrationName::GoogleDrive,
        "kuvo" | "kuvo_browser" => IntegrationName::Kuvo,
        other => other.parse().unwrap_or(IntegrationName::Custom),
    }
}

/// Why a turn failed: from the kind the box gave its error, its HTTP status where it had one,
/// and, read here only, what its message says.
pub fn cause(kind: &str, status: Option<u16>, message: &str) -> Cause {
    let message = message.to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| message.contains(w));
    match kind {
        "signin" => return Cause::SignedOut,
        "auth" => return Cause::AuthExpired,
        "limit" => return Cause::PlanLimit,
        "tool" => return Cause::ToolFailed,
        "engine" => return Cause::EngineFailed,
        _ => {}
    }
    if says(&["context length", "context window", "too long", "maximum context", "prompt is too long"]) {
        return Cause::ContextTooLong;
    }
    if says(&["insufficient", "credit", "billing", "quota", "payment"]) {
        return Cause::OutOfCredit;
    }
    match status {
        Some(401) => return Cause::AuthRefused,
        Some(403) => return Cause::PermissionDenied,
        Some(404) => return Cause::ModelNotFound,
        Some(400 | 422) => return Cause::BadRequest,
        Some(408 | 504) => return Cause::Timeout,
        Some(429) => return Cause::RateLimited,
        Some(529) => return Cause::Overloaded,
        Some(500..=599) => return Cause::ProviderError,
        _ => {}
    }
    if says(&["overloaded"]) {
        Cause::Overloaded
    } else if says(&["rate limit", "too many requests"]) {
        Cause::RateLimited
    } else if says(&["timed out", "timeout"]) {
        Cause::Timeout
    } else if says(&["econnrefused", "enotfound", "network", "connection", "dns", "offline"]) {
        Cause::Network
    } else if says(&["no space left", "disk full", "enospc"]) {
        Cause::DiskFull
    } else if says(&["no such file or directory", "folder", "directory"]) && says(&["not found", "missing", "no such"]) {
        Cause::FolderMissing
    } else if says(&["model"]) && says(&["not found", "does not exist", "unknown", "unavailable", "not supported"]) {
        Cause::ModelUnavailable
    } else if says(&["content", "safety", "policy"]) && says(&["filter", "block", "violat"]) {
        Cause::ContentFiltered
    } else if says(&["not installed", "command not found", "enoent"]) {
        Cause::AgentMissing
    } else if says(&["exited", "crashed", "killed", "signal"]) {
        Cause::AgentExited
    } else if says(&["unauthorized", "not logged in", "sign in", "log in", "authentication"]) {
        Cause::AuthRefused
    } else if says(&["invalid json", "unexpected", "parse"]) {
        Cause::Protocol
    } else {
        Cause::Other
    }
}

/// One of Kuvo's own actions failed, by a fixed code.
pub fn failed(operation: crate::catalog::Operation, code: crate::catalog::Code) {
    crate::record(crate::catalog::SystemOperationFailed { operation: Some(operation), code: Some(code) });
}

/// A failure's code from an I/O error's kind: never its text.
pub fn code(error: &std::io::Error) -> crate::catalog::Code {
    use crate::catalog::Code;
    use std::io::ErrorKind::*;
    match error.kind() {
        NotFound => Code::NotFound,
        PermissionDenied => Code::Permission,
        ConnectionRefused | ConnectionReset | ConnectionAborted | NotConnected | AddrNotAvailable => {
            Code::Network
        }
        TimedOut => Code::Timeout,
        AlreadyExists => Code::Conflict,
        InvalidInput | InvalidData => Code::Invalid,
        StorageFull => Code::DiskFull,
        Unsupported => Code::Unavailable,
        _ => Code::Other,
    }
}

/// What each MCP server or integration was last seen as, by its name (kept here only), so only
/// a change is counted: connecting, failing, or dropping after it was connected.
static LAST_SEEN: std::sync::Mutex<std::collections::BTreeMap<String, bool>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

pub fn integration_seen(name: &str, connected: bool, failed: bool) {
    use crate::catalog::{IntegrationState, IntegrationStatus};
    let Ok(mut seen) = LAST_SEEN.lock() else { return };
    let before = seen.get(name).copied();
    let state = match (before, connected, failed) {
        (Some(true), true, _) | (Some(false), false, true) => return,
        (_, true, _) => IntegrationState::Connected,
        (_, false, true) => IntegrationState::Failed,
        (Some(true), false, false) => IntegrationState::Dropped,
        _ => return,
    };
    seen.insert(name.to_owned(), connected);
    crate::record(IntegrationStatus { name: Some(integration(name)), state: Some(state) });
}
