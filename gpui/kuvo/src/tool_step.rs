//! Human-language presentation of non-engine tool steps (Kuvo tools and MCP tools).
//!
//! Only what a person would say is shown:
//! - Closed rows pair the tool's icon with plain words naming the target naturally
//!   (e.g. `"Messaged Mira"`, `"#231 → In review"`, `"Wake-up today 19:30 · Check whether the
//!   release build passed"`, `"Canceled the wake-up · Check groundwork branch"`).
//! - Opened details show only the human content (the message text, the Work Queue note,
//!   the wake-up's note; for unknown MCP tools, the main text argument and main text result).
//! - Internal IDs (`ses_…`, `wake_…`, request IDs, UUIDs), raw parameter names/flags
//!   (`to`, `wait`, `true`/`false`, `item`, `status`, `summary`), `"Sent"`/`"Returned"`
//!   headings, boilerplate confirmations (`"Delivered"`, `"Scheduled …"`), relative deltas
//!   (`"+2h"`), and timezone offsets (`"(+03:00)"`) are never shown.

use gpui::SharedString;
use kuvo_ui::IconName;
use serde_json::Value;

use crate::time;

/// How a tool step's closed row reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub icon: IconName,
    pub label: SharedString,
    pub target: Option<SharedString>,
    pub target_mono: bool,
}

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
fn kuvo_tool_name(name: &str) -> &str {
    kuvo_box::own_tools::tool(name).unwrap_or(name)
}

/// Whether `name` is Kuvo's inter-agent `send_message` tool, which renders as a standalone
/// message card in the conversation rather than inside a step group.
pub fn is_send_message(name: &str) -> bool {
    kuvo_tool_name(name) == "send_message"
}

/// A message sent by this agent via `send_message`, plus its optional waited reply or error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentMessage {
    pub to: String,
    pub session: Option<String>,
    pub text: String,
    pub busy: bool,
    pub error: Option<String>,
    /// Where its box says it was sent but its delivery couldn't be confirmed (`sendResult`
    /// `unconfirmed`), the box's words for it: never the tool's own reply.
    pub note: Option<String>,
    /// `(sender_name, reply_text)` when `send_message` waited and received a reply.
    pub reply: Option<(String, String)>,
}

/// What a step's box says of it besides its words: how a message it sent went (`sendResult`), the
/// answer an old message waited for (`sendReply`), and when a wake-up it scheduled is due
/// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
/// (`wakeAt`). Each is none from a box before it said it: the step then reads plainly, from its
/// call, never from the box's words.
#[derive(Clone, Copy, Debug, Default)]
pub struct Told<'a> {
    pub sent: Option<&'a kuvo_box::messages::SendResult>,
    pub reply: Option<&'a kuvo_box::messages::SendReply>,
    pub wake_at: Option<i64>,
    pub cancel_summary: Option<&'a str>,
    pub queue_number: Option<u64>,
}

impl<'a> Told<'a> {
    pub fn of(content: &'a kuvo_box::messages::Content) -> Self {
        match content {
            kuvo_box::messages::Content::Tool { sent, reply, wake_at, cancel_summary, queue_number, .. } => Self { sent: sent.as_ref(), reply: reply.as_ref(), wake_at: *wake_at, cancel_summary: cancel_summary.as_deref(), queue_number: *queue_number },
            _ => Self::default(),
        }
    }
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

/// Plain error text for a failed tool step, without a repeated `"Error:"` prefix or internal IDs.
pub fn clean_error(raw: &str) -> String {
    let mut text = raw.trim();
    loop {
        let lower = text.to_ascii_lowercase();
        let next = [
            "mcp error:",
            "tool error:",
            "error:",
            "failed:",
            "exception:",
        ]
        .iter()
        .find_map(|prefix| lower.starts_with(prefix).then(|| text[prefix.len()..].trim_start()));
        match next {
            Some(stripped) if !stripped.is_empty() => text = stripped,
            _ => break,
        }
    }
    strip_parenthetical_ids(text)
}

/// Extracts and cleans the error message of a failed tool step.
pub fn tool_error(state: &Value) -> Option<String> {
    let raw = state
        .get("error")
        .and_then(|error| {
            error
                .as_str()
                .map(str::to_owned)
                .or_else(|| error.get("message").and_then(Value::as_str).map(str::to_owned))
        })
        .or_else(|| {
            let status = state.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "failed" || status == "error" {
                let text = printed(state);
                (!text.trim().is_empty()).then_some(text)
            } else {
                None
            }
        })?;
    let cleaned = clean_error(&raw);
    (!cleaned.is_empty()).then_some(cleaned)
}

/// Closed-row presentation for a non-engine tool call (Kuvo tools and unknown MCP tools).
/// Returns `None` for built-in engine tools and `show_file`, which `entries.rs` handles directly.
pub fn present(
    name: &str,
    title: Option<&str>,
    doing: Option<&str>,
    state: &Value,
    busy: bool,
    told: Told,
    now_ms: f64,
) -> Option<Presentation> {
    if is_engine_tool(name) || kuvo_box::own_tools::is(name, "show_file") {
        return None;
    }
    let input = state.get("input").unwrap_or(&Value::Null);
    if state["toolLookup"].is_object()
        && let Some(label) = (if busy { doing.or(title) } else { title })
    {
        return Some(Presentation {
            icon: IconName::Search,
            label: label.to_owned().into(),
            target: None,
            target_mono: false,
        });
    }
    match kuvo_tool_name(name) {
        // COMPAT(2027-03-11): Older titles may leave the query for the row to show.
        "find_tools" => {
            let mut row = present_unknown(name, title, doing, input, busy);
            row.icon = IconName::Search;
            if row.label.contains(" · ") {
                row.target = None;
            }
            Some(row)
        }
        "send_message" => Some(present_send_message(told, input, busy)),
        "queue_update" => Some(present_queue_update(input, busy)),
        "queue_add" => Some(present_queue_add(told, input, busy)),
        "queue_hand" => Some(present_queue_hand(input, busy)),
        "queue_remove" => Some(present_queue_remove(input, busy)),
        "queue_show" => Some(present_queue_show(input, busy)),
        "queue_list" => Some(present_queue_list(input, busy)),
        "schedule_wake_up" => Some(present_schedule_wake_up(input, busy, told, now_ms)),
        "cancel_wake_up" => Some(present_cancel_wake_up(told, input, busy)),
        "watch_for_change" => Some(present_watch(input, busy)),
        "notify_user" => Some(present_notify_user(input, busy)),
        "read_conversation" => Some(present_read_conversation(title, input, busy)),
        _ => Some(present_unknown(name, title, doing, input, busy)),
    }
}

/// The Work Queue item a Work Queue step is about, by its number, when its row names one: the
/// item it changed, handed, removed or checked, or the one it added.
pub fn queue_item(name: &str, state: &Value, told: Told) -> Option<u64> {
    let input = state.get("input").unwrap_or(&Value::Null);
    let number = match kuvo_tool_name(name) {
        "queue_update" | "queue_hand" | "queue_remove" | "queue_show" => format_item_number(input),
        "queue_add" => told.queue_number.map(|n| format!("#{n}")),
        _ => None,
    }?;
    number.strip_prefix('#')?.parse().ok()
}

/// Human-only details shown when a non-engine tool step is opened.
pub fn note(name: &str, state: &Value) -> Option<Note> {
    if is_engine_tool(name) || kuvo_box::own_tools::is(name, "show_file") {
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
        "watch_for_change" => note_watch(input),
        "notify_user" => note_from_fields(input, &["body", "message", "text", "note"]),
        "read_conversation" => None,
        "start_session" => note_from_fields(input, &["prompt", "message", "text", "task"]),
        "stop_session" | "compact_session" | "list_sessions" | "list_agents" | "list_wake_ups"
        | "list_models" | "list_projects" | "plan_limits" | "use_limit_reset" | "queue_labels"
        | "vault_items" => None,
        _ => note_unknown(state, input),
    }
}

// MARK: Known Kuvo tools

/// A session started with a task, as the words sent to it: the session as its box names it on the
/// step (`startedSession`), and the task it was given.
pub fn started_session(started: &kuvo_box::messages::StartedSession, state: &Value) -> SentMessage {
    let input = state.get("input").unwrap_or(&Value::Null);
    let text = first_text_field(input, &["task", "prompt", "message", "text"]).unwrap_or_default();
    SentMessage { to: started.title.clone(), session: Some(started.session.clone()), text, busy: false, error: None, note: None, reply: None }
}

/// A session's question answered, as the words sent to it: the session as its box names it on the
/// step (`answeredSession`), and the answer given (a question's words, else the line why).
pub fn answered_session(answered: &kuvo_box::messages::StartedSession, state: &Value) -> SentMessage {
    let input = state.get("input").unwrap_or(&Value::Null);
    let text = first_text_field(input, &["answer", "reason"]).unwrap_or_default();
    SentMessage { to: answered.title.clone(), session: Some(answered.session.clone()), text, busy: false, error: None, note: None, reply: None }
}

/// Extracts a standalone `send_message` card (and an old one's waited reply) from a tool step.
/// `told.sent`: how it went, as its box says it (`sendResult`): then it failed only where the box
/// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
/// says it wasn't delivered, in the box's words, never the tool's own reply (a box before it said
/// so: as the step's status and its error, as it is).
pub fn sent_message(state: &Value, told: Told) -> SentMessage {
    use kuvo_box::messages::SendOutcome;
    let input = state.get("input").unwrap_or(&Value::Null);
    let status = state.get("status").and_then(Value::as_str).unwrap_or("");
    let busy = matches!(status, "running" | "streaming" | "pending");
    // (Heard failing, before it's read again with what its box says of it: nothing said yet,
    // never the tool's own reply.)
    let awaits = state.get(kuvo_box::messages::AWAITS_RESULT) == Some(&Value::Bool(true));
    let failed = match told.sent {
        Some(sent) => sent.outcome != SendOutcome::Sent,
        None => (status == "failed" || status == "error") && !awaits,
    };
    let to = recipient(told, input).unwrap_or_else(|| "an agent".to_owned());
    let session = recipient_session(input);
    let text = first_text_field(input, &["text", "message", "body", "content"]).unwrap_or_default();
    let error = match told.sent {
        Some(sent) => failed.then(|| sent.words.clone()),
        None => failed.then(|| tool_error(state)).flatten(),
    };
    let reply = told.reply.filter(|_| !busy && !failed && !awaits).map(|reply| (reply.from.clone(), reply.text.clone()));
    // (Sent, its delivery unconfirmed, as its box says: its words under it.)
    let note = told.sent.filter(|sent| sent.outcome == SendOutcome::Sent && sent.unconfirmed && !busy).map(|sent| sent.words.trim().to_owned()).filter(|words| !words.is_empty());
    SentMessage { to, session, text, busy, error, note, reply }
}

fn present_send_message(told: Told, input: &Value, busy: bool) -> Presentation {
    let label = match (busy, recipient(told, input)) {
        (true, Some(name)) => format!("Messaging {name}"),
        (false, Some(name)) => format!("Messaged {name}"),
        (true, None) => "Messaging an agent".to_owned(),
        (false, None) => "Messaged an agent".to_owned(),
    };
    Presentation {
        icon: IconName::Send,
        label: label.into(),
        target: None,
        target_mono: false,
    }
}

/// The session a message was sent to, where the call named it by its address.
fn recipient_session(input: &Value) -> Option<String> {
    let raw = input.get("to").and_then(Value::as_str)?.trim();
    if is_session_address(raw) {
        return Some(raw.to_owned());
    }
    extract_session_in_parens(raw)
}

fn is_session_address(s: &str) -> bool {
    s.starts_with("ses") && s.len() > 3 && !s.contains(char::is_whitespace) && s != "unknown"
}

fn extract_session_in_parens(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(open) = rest.find('(') {
        let after = &rest[open + 1..];
        let close = after.find(')')?;
        let inside = after[..close].trim();
        if is_session_address(inside) {
            return Some(inside.to_owned());
        }
        rest = &after[close + 1..];
    }
    None
}

/// Who a message is for: as its box names them (`sendResult.target`), else as the call did.
fn recipient(told: Told, input: &Value) -> Option<String> {
    told.sent.and_then(|sent| clean_person(&sent.target)).or_else(|| {
        ["to", "recipient", "agent", "bot", "name"]
            .iter()
            .find_map(|field| input.get(*field).and_then(Value::as_str).and_then(clean_person))
    })
}

fn present_queue_update(input: &Value, busy: bool) -> Presentation {
    let item = format_item_number(input);
    let status = input
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_queue_status);
    let title = first_short_field(input, &["title"]);
    let working = input.get("working").and_then(Value::as_bool);
    let has_note = first_text_field(input, &["note", "progress_note", "progressNote", "body", "comment"]).is_some();

    let (label, target) = match (item, status, working) {
        (Some(item), Some(status), _) => (format!("{item} → {status}"), title.map(|t| format!("· {t}"))),
        (Some(item), None, Some(true)) => (format!("Started {item}"), title.map(|t| format!("· {t}"))),
        (Some(item), None, Some(false)) => (format!("Paused {item}"), title.map(|t| format!("· {t}"))),
        (Some(item), None, None) if title.is_some() => (item, title.map(|t| format!("· {t}"))),
        (Some(item), None, None) if has_note => (format!("Noted on {item}"), None),
        (Some(item), None, None) => (if busy { format!("Updating {item}") } else { format!("Updated {item}") }, None),
        (None, Some(status), _) => (format!("Work Queue → {status}"), title.map(|t| format!("· {t}"))),
        (None, None, _) => (
            if busy { "Updating Work Queue" } else { "Updated Work Queue" }.to_owned(),
            title.map(|t| format!("· {t}")),
        ),
    };
    Presentation {
        icon: IconName::Queue,
        label: label.into(),
        target: target.map(SharedString::from),
        target_mono: false,
    }
}

fn present_queue_add(told: Told, input: &Value, busy: bool) -> Presentation {
    let item = told.queue_number.map(|n| format!("#{n}"));
    let title = first_short_field(input, &["title"]);
    let label = match (busy, item) {
        (true, _) => "Adding to Work Queue".to_owned(),
        (false, Some(item)) => format!("Added {item}"),
        (false, None) => "Added to Work Queue".to_owned(),
    };
    Presentation {
        icon: IconName::Queue,
        label: label.into(),
        target: title.map(|t| SharedString::from(format!("· {t}"))),
        target_mono: false,
    }
}

fn present_queue_hand(input: &Value, busy: bool) -> Presentation {
    let item = format_item_number(input);
    let to = ["to", "assignee", "agent", "bot"]
        .iter()
        .find_map(|field| input.get(*field).and_then(Value::as_str).and_then(clean_person));
    let verb = if busy { "Handing" } else { "Handed" };
    let label = match (item, to) {
        (Some(item), Some(to)) => format!("{verb} {item} to {to}"),
        (Some(item), None) => format!("{verb} {item}"),
        (None, Some(to)) => format!("{verb} to {to}"),
        (None, None) => if busy { "Handing off Work Queue item" } else { "Handed off Work Queue item" }.to_owned(),
    };
    Presentation {
        icon: IconName::Queue,
        label: label.into(),
        target: None,
        target_mono: false,
    }
}

fn present_queue_remove(input: &Value, busy: bool) -> Presentation {
    let label = match format_item_number(input) {
        Some(item) => format!("{} {item}", if busy { "Removing" } else { "Removed" }),
        None => if busy { "Removing from Work Queue" } else { "Removed from Work Queue" }.to_owned(),
    };
    Presentation {
        icon: IconName::Queue,
        label: label.into(),
        target: None,
        target_mono: false,
    }
}

fn present_queue_show(input: &Value, busy: bool) -> Presentation {
    let label = match format_item_number(input) {
        Some(item) => format!("{} {item}", if busy { "Checking" } else { "Checked" }),
        None => if busy { "Checking Work Queue" } else { "Checked Work Queue" }.to_owned(),
    };
    Presentation {
        icon: IconName::Queue,
        label: label.into(),
        target: None,
        target_mono: false,
    }
}

fn present_queue_list(input: &Value, busy: bool) -> Presentation {
    let filter = input
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_queue_status)
        .or_else(|| first_short_field(input, &["query", "search", "label"]));
    Presentation {
        icon: IconName::Queue,
        label: if busy { "Checking Work Queue" } else { "Checked Work Queue" }.into(),
        target: filter.map(|f| SharedString::from(format!("· {f}"))),
        target_mono: false,
    }
}

fn present_schedule_wake_up(input: &Value, busy: bool, told: Told, now_ms: f64) -> Presentation {
    // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    // (When it's due, as its box says it; a box before it did says nothing of when.)
    let when = told.wake_at.map(|at| format_local_ms(at as f64, now_ms));
    let summary = wake_summary(input);
    let label = match (busy, when) {
        (_, Some(when)) => format!("Wake-up {when}"),
        (true, None) => "Scheduling a wake-up".to_owned(),
        (false, None) => "Wake-up".to_owned(),
    };
    Presentation {
        icon: IconName::Alarm,
        label: label.into(),
        target: summary.map(|s| SharedString::from(format!("· {s}"))),
        target_mono: false,
    }
}

fn wake_summary(input: &Value) -> Option<String> {
    first_short_field(input, &["summary", "title"]).or_else(|| {
        first_text_field(input, &["note", "message"])
            .map(|note| single_line_excerpt(&note, 80))
            .filter(|line| !line.is_empty())
    })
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

fn present_cancel_wake_up(told: Told, input: &Value, busy: bool) -> Presentation {
    let summary = first_short_field(input, &["summary", "title", "note"])
        .or_else(|| told.cancel_summary.map(|summary| single_line_excerpt(summary, 80)));
    let label = if busy { "Canceling the wake-up" } else { "Canceled the wake-up" };
    Presentation {
        icon: IconName::Alarm,
        label: label.into(),
        target: summary.map(|s| SharedString::from(format!("· {s}"))),
        target_mono: false,
    }
}

fn present_watch(input: &Value, busy: bool) -> Presentation {
    let summary = first_short_field(input, &["summary", "title", "note"]);
    Presentation {
        icon: IconName::Alarm,
        label: if busy { "Setting up a watch" } else { "Watch" }.into(),
        target: summary.map(|s| SharedString::from(format!("· {s}"))),
        target_mono: false,
    }
}

fn note_watch(input: &Value) -> Option<Note> {
    let note = first_text_field(input, &["note", "check", "prompt"])?;
    if first_short_field(input, &["summary", "title"]).as_deref() == Some(note.as_str()) {
        return None;
    }
    Some(Note { primary: note, secondary: None })
}

fn present_notify_user(input: &Value, busy: bool) -> Presentation {
    let title = first_short_field(input, &["title", "summary"]);
    Presentation {
        icon: IconName::Bell,
        label: if busy { "Notifying you" } else { "Notified you" }.into(),
        target: title.map(|t| SharedString::from(format!("· {t}"))),
        target_mono: false,
    }
}

fn present_read_conversation(title: Option<&str>, input: &Value, busy: bool) -> Presentation {
    let who = ["agent", "bot", "name", "to", "session"]
        .iter()
        .find_map(|field| input.get(*field).and_then(Value::as_str).and_then(clean_person));
    let label = match (busy, who) {
        (true, Some(name)) => format!("Reading {name}’s conversation"),
        (false, Some(name)) => format!("Read {name}’s conversation"),
        (true, None) => title.unwrap_or("Reading a conversation").to_owned(),
        (false, None) => title.unwrap_or("Read a conversation").to_owned(),
    };
    Presentation {
        icon: IconName::Message,
        label: label.into(),
        target: None,
        target_mono: false,
    }
}

fn note_from_fields(input: &Value, fields: &[&str]) -> Option<Note> {
    first_text_field(input, fields).map(|primary| Note { primary, secondary: None })
}

// MARK: Unknown / MCP tool fallback

/// Summarizes an unknown or third-party MCP tool for the closed row:
/// - Icon: `Globe` for browser tools, `Sliders` otherwise.
/// - Verb: the box's plain title (`doing` while running, `title` when done), falling back to
///   `"Using a tool"` / `"Used a tool"` (never the raw tool ID).
/// - Target: the single most meaningful short string argument (skipping internal IDs,
///   technical/flag keys, non-strings, JSON blobs, and multiline or long text).
fn present_unknown(
    name: &str,
    title: Option<&str>,
    doing: Option<&str>,
    input: &Value,
    busy: bool,
) -> Presentation {
    let icon = unknown_icon(name);
    let label = if busy {
        doing.or(title).unwrap_or("Using a tool")
    } else {
        title.unwrap_or("Used a tool")
    };
    let short_arg = pick_short_arg(input);
    let target = short_arg.map(|arg| {
        if label.contains(" · ") {
            SharedString::from(arg)
        } else {
            SharedString::from(format!("· {arg}"))
        }
    });
    Presentation {
        icon,
        label: SharedString::from(label.to_owned()),
        target,
        target_mono: false,
    }
}

fn unknown_icon(name: &str) -> IconName {
    let short = kuvo_tool_name(name);
    if short.starts_with("browser_") {
        IconName::Globe
    } else if short.starts_with("vault_") {
        IconName::Shield
    } else if short.contains("session") || short.contains("agent") {
        IconName::Bot
    } else if short.contains("wake") {
        IconName::Alarm
    } else {
        IconName::Sliders
    }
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

fn pick_short_arg(input: &Value) -> Option<String> {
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

// MARK: Human time formatting for wake-ups

fn local_day(ms: f64) -> i64 {
    let sec = (ms / 1000.0).floor() as i64;
    (sec + crate::pasted::utc_offset(sec)).div_euclid(86_400)
}

fn format_local_ms(due_ms: f64, now_ms: f64) -> String {
    let sec = (due_ms / 1000.0).floor() as i64;
    let local = sec + crate::pasted::utc_offset(sec);
    let day = local.div_euclid(86_400);
    let of_day = local.rem_euclid(86_400);
    format_local_day_time(day, of_day / 3600, (of_day % 3600) / 60, local_day(now_ms))
}

fn format_local_day_time(day: i64, hh: i64, mm: i64, now_day: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    match day - now_day {
        0 => format!("today {hh:02}:{mm:02}"),
        1 => format!("tomorrow {hh:02}:{mm:02}"),
        -1 => format!("yesterday {hh:02}:{mm:02}"),
        _ => {
            let ((year, month, date), (this_year, _, _)) = (time::civil(day), time::civil(now_day));
            let month = MONTHS[(month as usize).clamp(1, 12) - 1];
            if year == this_year {
                format!("{month} {date} {hh:02}:{mm:02}")
            } else {
                format!("{month} {date}, {year} {hh:02}:{mm:02}")
            }
        }
    }
}

// MARK: Cleaning & ID/boilerplate filtering helpers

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

fn is_flag_word(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "true" | "false" | "yes" | "no" | "null" | "none" | "default" | "auto" | "ok"
    )
}

fn looks_like_json(s: &str) -> bool {
    (s.starts_with('{') && s.ends_with('}')) || (s.starts_with('[') && s.ends_with(']'))
}

/// Boilerplate confirmations that add no human information once the step succeeded.
fn is_confirmation(text: &str) -> bool {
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

/// Cleans a person/agent name: strips leading `&`/`@`, parenthetical internal IDs (`(ses_…)`),
/// and trailing `" · ses_…"` suffixes, returning `None` if nothing human remains.
pub fn clean_person(raw: &str) -> Option<String> {
    let stripped = strip_parenthetical_ids(raw);
    let stripped = match stripped.rsplit_once(" · ") {
        Some((head, tail)) if is_internal_id(tail.trim()) => head,
        _ => &stripped,
    };
    let stripped = stripped.trim().trim_start_matches(['&', '@']).trim();
    if stripped.is_empty() || is_internal_id(stripped) {
        return None;
    }
    Some(stripped.to_owned())
}

/// Removes parenthetical internal IDs such as `" (ses_1ac77df1a001YU3j)"` or `" [wake_4b19]"`.
fn strip_parenthetical_ids(text: &str) -> String {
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

fn format_item_number(input: &Value) -> Option<String> {
    for field in ["item", "number", "id"] {
        let Some(val) = input.get(field) else { continue };
        if let Some(n) = val.as_u64() {
            return Some(format!("#{n}"));
        }
        if let Some(s) = val.as_str() {
            let s = s.trim();
            if let Some(num) = s.strip_prefix('#') {
                if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                    return Some(format!("#{num}"));
                }
            } else if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
                return Some(format!("#{s}"));
            } else if let Some(num) = s.strip_prefix("wqi_") {
                if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                    return Some(format!("#{num}"));
                }
            }
        }
    }
    None
}

fn format_queue_status(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "needs-you" | "needs_you" | "needs you" => "Needs you".to_owned(),
        "in-review" | "in_review" | "in review" => "In review".to_owned(),
        "in-progress" | "in_progress" | "in progress" => "In progress".to_owned(),
        "waiting" => "Waiting".to_owned(),
        "todo" | "to-do" | "to_do" | "to do" => "To do".to_owned(),
        "backlog" => "Backlog".to_owned(),
        "done" => "Done".to_owned(),
        "canceled" | "cancelled" => "Canceled".to_owned(),
        _ => {
            let trimmed = raw.trim();
            let mut chars = trimmed.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        }
    }
}

fn first_text_field(input: &Value, fields: &[&str]) -> Option<String> {
    fields.iter().find_map(|field| {
        let val = input.get(*field).and_then(Value::as_str)?.trim();
        (!val.is_empty() && !is_internal_id(val)).then(|| val.to_owned())
    })
}

fn first_short_field(input: &Value, fields: &[&str]) -> Option<String> {
    fields.iter().find_map(|field| {
        let val = input.get(*field).and_then(Value::as_str)?.trim();
        (!val.is_empty() && !is_internal_id(val)).then(|| single_line_excerpt(val, 80))
    })
}

fn single_line_excerpt(text: &str, max_chars: usize) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let count = line.chars().count();
    if count <= max_chars {
        line.to_owned()
    } else {
        let cut: String = line.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", cut.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // 2026-11-14T09:53:20Z
    const NOW: f64 = 1_794_650_000_000.0;

    #[test]
    fn send_message_shows_person_and_message_text_only() {
        let state = json!({
            "status": "completed",
            "input": {
                "to": "&Mira (ses_1ac77df1a001YU3j)",
                "wait": false,
                "text": "Groundwork is merged and Flow is wired in."
            },
            "content": [{ "type": "text", "text": "Delivered to &Mira (ses_1ac77df1a001YU3j)." }]
        });
        let p = present("kuvo-browser_send_message", Some("Sent a message"), Some("Sending a message"), &state, false, Told::default(), NOW).unwrap();
        assert_eq!(p.icon, IconName::Send);
        assert_eq!(p.label.as_ref(), "Messaged Mira");
        assert_eq!(p.target, None);

        let n = note("kuvo-browser_send_message", &state).unwrap();
        assert_eq!(n.primary, "Groundwork is merged and Flow is wired in.");
        assert_eq!(n.secondary, None, "Delivered confirmation is never shown");

        // When `to` is only an internal id: named as its box names them, never ses_…, and never
        // read from the box's words (#5196).
        let only_id = json!({
            "status": "completed",
            "input": { "to": "ses_1ac77df1a001YU3j", "text": "Ready for review." },
            "content": [{ "type": "text", "text": "Delivered to Mira." }]
        });
        let sent = sent_to("Mira");
        let p2 = present("kuvo-browser_send_message", Some("Sent a message"), None, &only_id, false, Told { sent: Some(&sent), ..Told::default() }, NOW).unwrap();
        assert_eq!(p2.label.as_ref(), "Messaged Mira");
        let old = present("kuvo-browser_send_message", Some("Sent a message to Mira"), None, &only_id, false, Told::default(), NOW).unwrap();
        assert_eq!(old.label.as_ref(), "Messaged an agent", "a box before it named them");
    }

    fn sent_to(target: &str) -> kuvo_box::messages::SendResult {
        kuvo_box::messages::SendResult { outcome: kuvo_box::messages::SendOutcome::Sent, target: target.into(), words: "Sent.".into(), unconfirmed: false }
    }

    #[test]
    fn queue_update_shows_item_arrow_status_and_note_only() {
        let state = json!({
            "status": "completed",
            "input": {
                "item": "231",
                "status": "in-review",
                "note": "Flow view wired; light and dark shots rendered."
            },
            "content": [{ "type": "text", "text": "Updated #231 — status set to In review." }]
        });
        let p = present("kuvo-browser_queue_update", Some("Updated a Work Queue item"), None, &state, false, Told::default(), NOW).unwrap();
        assert_eq!(p.icon, IconName::Queue);
        assert_eq!(p.label.as_ref(), "#231 → In review");
        assert_eq!(p.target, None);

        let n = note("kuvo-browser_queue_update", &state).unwrap();
        assert_eq!(n.primary, "Flow view wired; light and dark shots rendered.");
        assert_eq!(n.secondary, None);
    }

    #[test]
    fn schedule_wake_up_formats_human_time_and_hides_confirmation() {
        let state = json!({
            "status": "completed",
            "input": {
                "when": "today 19:30",
                "summary": "Check whether the release build passed",
                "note": "Check CI for kuvo/900-batch-c-drafts and report any failing checks."
            },
            "content": [{ "type": "text", "text": "Scheduled 1794657200-a3f9 for today at 19:30 (+03:00)." }]
        });
        // When it's due, as its box says it (`wakeAt`): two hours from now.
        let at = NOW as i64 + 2 * 3_600_000;
        let p = present("kuvo-browser_schedule_wake_up", Some("Scheduled a wake-up"), None, &state, false, Told { wake_at: Some(at), ..Told::default() }, NOW).unwrap();
        assert_eq!(p.icon, IconName::Alarm);
        assert_eq!(p.label.as_ref(), format!("Wake-up {}", format_local_ms(at as f64, NOW)));
        assert!(p.label.starts_with("Wake-up today ") || p.label.starts_with("Wake-up tomorrow "), "{}", p.label);
        assert_eq!(p.target.as_deref(), Some("· Check whether the release build passed"));
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // A box before it said when: the row says no time, never one read from its words or the
        // call's (#5196).
        let old = present("kuvo-browser_schedule_wake_up", Some("Scheduled a wake-up"), None, &state, false, Told::default(), NOW).unwrap();
        assert_eq!(old.label.as_ref(), "Wake-up");
        assert_eq!(old.target, p.target);

        let n = note("kuvo-browser_schedule_wake_up", &state).unwrap();
        assert_eq!(n.primary, "Check CI for kuvo/900-batch-c-drafts and report any failing checks.");
        assert_eq!(n.secondary, None);
    }

    #[test]
    fn cancel_wake_up_hides_wake_id_and_shows_summary() {
        let state = json!({
            "status": "completed",
            "input": { "id": "wake_4b19" },
            "content": [{ "type": "text", "text": "Canceled wake_4b19 (Check groundwork branch)." }]
        });
        let p = present("kuvo-browser_cancel_wake_up", Some("Canceled a wake-up"), None, &state, false, Told { cancel_summary: Some("Check groundwork branch"), ..Told::default() }, NOW).unwrap();
        assert_eq!(p.icon, IconName::Alarm);
        assert_eq!(p.label.as_ref(), "Canceled the wake-up");
        assert_eq!(p.target.as_deref(), Some("· Check groundwork branch"));
        assert_eq!(note("kuvo-browser_cancel_wake_up", &state), None);
        let old = present("kuvo-browser_cancel_wake_up", None, None, &state, false, Told::default(), NOW).unwrap();
        assert_eq!(old.target, None, "never read the old reply text");
    }

    #[test]
    fn queue_add_names_only_the_item_its_box_reports() {
        let state = json!({"status":"completed","input":{"title":"Check #77"},"content":[{"type":"text","text":"Added #92"}]});
        let old = present("kuvo-browser_queue_add", None, None, &state, false, Told::default(), NOW).unwrap();
        assert_eq!(old.label.as_ref(), "Added to Work Queue");
        assert_eq!(queue_item("kuvo-browser_queue_add", &state, Told::default()), None);
        let told = Told { queue_number: Some(93), ..Told::default() };
        let new = present("kuvo-browser_queue_add", None, None, &state, false, told, NOW).unwrap();
        assert_eq!(new.label.as_ref(), "Added #93");
        assert_eq!(queue_item("kuvo-browser_queue_add", &state, told), Some(93));
    }

    #[test]
    fn clean_error_strips_error_prefix_and_internal_ids() {
        assert_eq!(clean_error("Error: #999 not found"), "#999 not found");
        assert_eq!(clean_error("MCP error: Error: Item #999 not found (wqi_999)"), "Item #999 not found");
        assert_eq!(clean_error("#999 not found"), "#999 not found");
    }

    #[test]
    fn unknown_mcp_tool_picks_single_short_arg_and_main_text_only() {
        let state = json!({
            "status": "completed",
            "input": {
                "team_id": "team_9f2a8b1c",
                "draft": false,
                "priority": 2,
                "title": "Tighten dark mode borders",
                "description": "Hairline borders on cards blend into the page background in dark appearance."
            },
            "content": [{ "type": "text", "text": "Created KUV-412 in Design Backlog." }]
        });
        let p = present("linear_create_issue", Some("Linear · Create issue"), Some("Linear · Creating issue"), &state, false, Told::default(), NOW).unwrap();
        assert_eq!(p.icon, IconName::Sliders);
        assert_eq!(p.label.as_ref(), "Linear · Create issue");
        assert_eq!(p.target.as_deref(), Some("Tighten dark mode borders"));

        let n = note("linear_create_issue", &state).unwrap();
        assert_eq!(n.primary, "Hairline borders on cards blend into the page background in dark appearance.");
        assert_eq!(n.secondary.as_deref(), Some("Created KUV-412 in Design Backlog."));
    }

    #[test]
    fn unknown_mcp_tool_never_dumps_raw_json_or_internal_ids() {
        let state = json!({
            "status": "completed",
            "input": { "session": "ses_1", "wait": true },
            "content": [{ "type": "text", "text": "{\"id\":\"req_82ab12cd\",\"ok\":true}" }]
        });
        let p = present("kuvo-browser_start_session", Some("Started a session"), Some("Starting a session"), &state, true, Told::default(), NOW).unwrap();
        assert_eq!(p.label.as_ref(), "Starting a session");
        assert_eq!(p.target, None);
        assert_eq!(note("kuvo-browser_start_session", &state), None);
    }

    #[test]
    fn internal_id_detector_catches_kuvo_uuids_and_tokens() {
        assert!(is_internal_id("ses_1"));
        assert!(is_internal_id("ses_1ac77df1a001YU3jx6hlwNrIkp"));
        assert!(is_internal_id("wake_4b19"));
        assert!(is_internal_id("1794657200-a3f9"));
        assert!(is_internal_id("550e8400-e29b-41d4-a716-446655440000"));
        assert!(!is_internal_id("Mira"));
        assert!(!is_internal_id("#231"));
        assert!(!is_internal_id("KUV-412"));
        assert!(!is_internal_id("Check groundwork branch"));
    }

    /// A session's name with dots in it is named whole on its card, never cut at its first dot
    /// ("To Rust box 7", #988): as its box names it.
    #[test]
    fn a_dotted_session_name_is_named_whole() {
        let name = "Rust box 7.2c: updates, install, uninstall (Codex)";
        let state = json!({ "status": "completed", "input": { "to": "ses_rb72", "text": "Ready?" }, "content": [{ "type": "text", "text": format!("Sent to {name}.") }] });
        let sent = sent_to(name);
        assert_eq!(sent_message(&state, Told { sent: Some(&sent), ..Told::default() }).to, name);
    }

    #[test]
    fn sent_message_reads_what_its_box_says_and_never_its_words() {
        use kuvo_box::messages::{SendOutcome, SendReply, SendResult};
        // Plain send: named as its box names them, keeps the session for Open, no reply.
        let plain = json!({
            "status": "completed",
            "input": { "to": "ses_mira", "wait": false, "text": "Flow view is wired and all tests pass." },
            "content": [{ "type": "text", "text": "Sent to Mira. Its answer, if it writes one, comes to you as a message." }]
        });
        let sent = sent_to("Mira");
        let msg = sent_message(&plain, Told { sent: Some(&sent), ..Told::default() });
        assert_eq!(msg.to, "Mira");
        assert_eq!(msg.session.as_deref(), Some("ses_mira"));
        assert_eq!(msg.text, "Flow view is wired and all tests pass.");
        assert!(!msg.busy);
        assert_eq!(msg.error, None);
        assert_eq!(msg.reply, None);
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // A box before it said who: named by the call where it names them, else "an agent"; never
        // read from the box's words (#5196).
        assert_eq!(sent_message(&plain, Told::default()).to, "an agent");

        // An old waited send: the answer as its box names it (`sendReply`), never read from the
        // reply's words; the name stripped of its & and address.
        let waited = json!({
            "status": "completed",
            "input": { "to": "&Release helper (ses_rel)", "wait": true, "text": "Is beta.35 green on CI?" },
            "content": [{ "type": "text", "text": "Release helper answered:\n\nGreen on macOS and Linux. Ready to tag." }]
        });
        let msg = sent_message(&waited, Told::default());
        assert_eq!(msg.to, "Release helper");
        assert_eq!(msg.session.as_deref(), Some("ses_rel"));
        assert_eq!(msg.reply, None, "none the box didn't name");
        let reply = SendReply { from: "Release helper".into(), text: "Green on macOS and Linux. Ready to tag.".into() };
        let msg = sent_message(&waited, Told { reply: Some(&reply), ..Told::default() });
        assert_eq!(msg.reply, Some(("Release helper".into(), "Green on macOS and Linux. Ready to tag.".into())));

        // Failed send: in its box's words, no reply.
        let failed = json!({
            "status": "failed",
            "input": { "to": "ses_build", "wait": false, "text": "Kick off the notarized build." },
            "error": "Error: Build runner can't be reached now. Try again later."
        });
        let result = SendResult { outcome: SendOutcome::Failed, target: "Build runner".into(), words: "It wasn't delivered.".into(), unconfirmed: false };
        let msg = sent_message(&failed, Told { sent: Some(&result), reply: Some(&reply), ..Told::default() });
        assert_eq!(msg.to, "Build runner");
        assert_eq!(msg.session.as_deref(), Some("ses_build"));
        assert_eq!(msg.error.as_deref(), Some("It wasn't delivered."));
        assert_eq!(msg.reply, None);
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // A box before it said how: its error as it is, its "Error:" prefix aside.
        let msg = sent_message(&failed, Told::default());
        assert_eq!(msg.to, "an agent");
        assert_eq!(msg.error.as_deref(), Some("Build runner can't be reached now. Try again later."));
        // Heard failing live, before it's read again with its box's result: nothing said of it,
        // never the tool's raw reply (#5050).
        let mut heard = failed.clone();
        heard[kuvo_box::messages::AWAITS_RESULT] = json!(true);
        heard["error"] = json!("Say what to write (text).\n\nInput schema: {\"type\":\"object\"}");
        assert_eq!(sent_message(&heard, Told::default()).error, None);
    }
}
