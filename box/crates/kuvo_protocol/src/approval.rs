//! The modes a box offers a conversation's agent (`kuvo/approval`, `kuvo/sessions/<id>/approval`):
//! which, in what order, and their words; what an agent asks before it does it; and what a subagent's
//! permissions can be set to. One definition: the box answers from it and the app's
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
    Mode { approval: "askFirst", title: "Ask First", detail: "Asks before it changes files or runs commands." },
    Mode { approval: "acceptEdits", title: "Accept Edits", detail: "Changes files in the project by itself. Asks before commands." },
    Mode { approval: "fullAccess", title: "Full Access", detail: "Never asks." },
];

/// The mode a new conversation starts in until another is picked.
pub const FIRST: &str = "askFirst";

/// Why Full Access can't be picked before it's confirmed on this computer.
pub const FULL_ACCESS_OFF: &str = "Full Access isn't confirmed on this computer yet: confirm it first.";

/// What a coding agent asks Kuvo before it does it: what a rule of yours can hold it to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asks {
    /// The actions a rule can be for (`shell`, `read`…) that it always asks before.
    pub before: &'static [&'static str],
    /// Before commands that only look as well (`git status`), where it asks before commands.
    pub looks: bool,
}

impl Asks {
    pub const EVERYTHING: Asks = Asks { before: &["shell", "edit", "read", "webfetch", "external_directory", "websearch", "subagent", "skill"], looks: true };
    pub const NOTHING: Asks = Asks { before: &[], looks: false };

    pub fn asks(&self, action: &str) -> bool {
        self.before.contains(&action)
    }
}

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

/// What a subagent's permissions are set for, each with its title and line, in order.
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
