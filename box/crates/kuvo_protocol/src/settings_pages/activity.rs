//! The activity card's switches: which sections the card over a conversation shows.

use serde_json::{Value, json};

use super::titled;

/// Each section's id, in the order the card draws them, and whether it shows before any choice.
/// (All do: a section with nothing in it isn't drawn.)
pub const SECTIONS: [(&str, bool); 8] = [
    ("sessions", true),
    ("subagents", true),
    ("processes", true),
    ("wake-ups", true),
    ("outputs", true),
    ("pictures", true),
    ("side-chats", true),
    ("context", true),
];

/// A switch's row id, for its section's id.
pub const PREFIX: &str = "activity-";

/// Each section's title and line on the page, by its id.
fn words(id: &str) -> (&'static str, &'static str) {
    match id {
        "sessions" => ("Sessions", "The sessions it started, at work and finished."),
        "subagents" => ("Subagents", "Its subagents at work and done."),
        "wake-ups" => ("Wake-ups", "When it wakes next, and what it checks now and then."),
        "outputs" => ("Files", "The files it made."),
        "pictures" => ("Pictures", "The pictures it made."),
        "side-chats" => ("Side chats", "Its side chats."),
        "context" => ("Context", "How full the conversation's context is, and when it's summarized."),
        _ => ("Commands", "Commands it left running."),
    }
}

/// The page's group: one switch a section, as chosen (`chosen`; a section never chosen: its default).
pub fn group(chosen: impl Fn(&str) -> Option<bool>) -> Value {
    let rows = SECTIONS
        .iter()
        .map(|(id, shown)| {
            let (title, line) = words(id);
            json!({ "id": format!("{PREFIX}{id}"), "title": title, "line": line, "kind": "switch", "value": chosen(id).unwrap_or(*shown), "can": true })
        })
        .collect();
    let mut card = titled("activity-card", "Activity Card", rows);
    card["note"] = json!("What the card over a conversation shows.");
    card
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("activity-*", None),
];
