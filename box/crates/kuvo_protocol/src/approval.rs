//! The modes a box offers a conversation's agent (`kuvo/approval`, `kuvo/sessions/<id>/approval`):
//! which, in what order, and their words; and what Settings › Permissions sets for the engine. One definition: the box answers from it and the app's
//! stand-in plays the box from it, so the app's tests and pictures can't offer a mode the box
//! doesn't.

use serde_json::{Value, json};

/// A mode a conversation can be set to, as a box offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    /// Its word on the wire.
    pub approval: &'static str,
    pub title: &'static str,
    pub detail: &'static str,
}

/// The modes a box offers, least first. (Auto isn't one: a conversation set to it before asks
/// first, and the wire still names it for older boxes.)
pub const OFFERED: [Mode; 3] = [
    Mode { approval: "askFirst", title: "Ask First", detail: "Asks before it edits files or runs commands." },
    Mode { approval: "acceptEdits", title: "Accept Edits", detail: "Edits files in the project on its own; asks before commands." },
    Mode { approval: "fullAccess", title: "Full Access", detail: "Runs everything and never asks." },
];

/// The mode a new conversation starts in until another is picked.
pub const FIRST: &str = "askFirst";

/// Why Full Access can't be picked before it's confirmed on this computer.
pub const FULL_ACCESS_OFF: &str = "Full Access isn't confirmed on this computer yet: confirm it first.";

/// The offered mode `approval` names, if it's one.
pub fn offered(approval: &str) -> Option<&'static Mode> {
    OFFERED.iter().find(|mode| mode.approval == approval)
}

/// The modes as a box lists them for a pick (`options`): Full Access unavailable until it's
/// confirmed here (`full_access`).
pub fn options(full_access: bool) -> Vec<Value> {
    OFFERED
        .iter()
        .map(|mode| {
            let mut option = json!({ "approval": mode.approval, "title": mode.title, "detail": mode.detail });
            if mode.approval == "fullAccess" && !full_access {
                option["unavailable"] = json!({ "reason": "fullAccessOff", "why": FULL_ACCESS_OFF });
            }
            option
        })
        .collect()
}

/// This computer's modes as `kuvo/approval` answers them: whether Full Access is confirmed, the
/// mode a new conversation starts in, the modes for the engine and the coding agents, and whether
/// other computers may start work here. (`auto` is kept on the wire, empty, for apps that read
/// whether Auto runs from it.)
pub fn here(full_access: bool, default: &str, other_computers: bool) -> Value {
    let options = options(full_access);
    json!({
        "fullAccess": full_access,
        "default": default,
        "auto": { "engine": {}, "agents": {} },
        "options": { "engine": options, "agents": options },
        "otherComputers": other_computers,
    })
}


/// Settings › Permissions' row for the mode a new session starts in: the one picked last, here or
/// in a conversation's mode menu (`default`), Full Access offered once it's been confirmed
/// (`full_access`).
pub fn default_mode_row(full_access: bool, default: Option<&str>) -> Value {
    let value = match default {
        Some("acceptEdits") => "acceptEdits",
        Some("fullAccess") if full_access => "fullAccess",
        _ => FIRST,
    };
    let choices: Vec<Value> = OFFERED
        .iter()
        .filter(|mode| mode.approval != "fullAccess" || full_access)
        .map(|mode| json!({ "id": mode.approval, "title": mode.title }))
        .collect();
    let line = if full_access {
        "Picking another in a conversation's mode menu changes it too."
    } else {
        "Picking another in a conversation's mode menu changes it too. Full Access is offered once you've confirmed it in one."
    };
    json!({ "id": "default-mode", "title": "New sessions start in", "line": line, "kind": "choice", "value": value, "choices": choices, "can": true })
}

/// What Settings › Permissions sets for the engine, each with its title and line, in order.
pub const ACTIONS: [(&str, &str, Option<&str>); 8] = [
    ("edit", "Edit files", Some("Changing, creating or deleting files.")),
    ("shell", "Run commands", Some("In the terminal.")),
    ("read", "Read files", Some("Files ending in .env ask first unless you allow this.")),
    ("external_directory", "Work outside the project", Some("In folders that aren't the project's.")),
    ("webfetch", "Open web pages", None),
    ("websearch", "Search the web", None),
    ("subagent", "Hand work to subagents", None),
    ("skill", "Use skills", None),
];

/// What each of them can be set to, with its title.
pub const EFFECTS: [(&str, &str); 3] = [("allow", "Allow"), ("ask", "Ask First"), ("deny", "Don't Allow")];

/// The note under them.
pub const ACTIONS_NOTE: &str = "For every session and mode. Don't Allow holds even in Full Access. Codex, Cursor, Grok and Antigravity may read files without asking.";

/// What the page doesn't set yet.
pub const NOT_ON_THE_PAGE: &str = "Rules for particular commands or files, approvals saved with Always, and blocks aren't on this page yet.";

/// What the engine does for `action` until it's set: work outside the project asks first.
pub fn engine_default(action: &str) -> &'static str {
    if action == "external_directory" { "ask" } else { "allow" }
}

#[cfg(test)]
mod tests {
    use super::OFFERED;

    #[test]
    fn offered_modes_do_not_describe_a_command_sandbox() {
        for mode in OFFERED {
            assert!(!format!("{} {}", mode.title, mode.detail).to_lowercase().contains("sandbox"));
        }
    }
}
