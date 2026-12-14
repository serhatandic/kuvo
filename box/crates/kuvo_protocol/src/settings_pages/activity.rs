//! The activity card's switches: which sections the card over a conversation shows.

use serde_json::{Value, json};

use super::titled;

/// Each section's id, in the order the card draws them, and whether it shows before any choice:
/// what's live, and Outputs.
pub const SECTIONS: [(&str, bool); 9] = [
    ("context", true),
    ("pause-at", true),
    ("wake-ups", true),
    ("outputs", true),
    ("pictures", true),
    ("sessions", true),
    ("subagents", true),
    ("side-chats", false),
    ("processes", true),
];

/// A switch's row id, for its section's id.
pub const PREFIX: &str = "activity-";

/// Each section's title and line on the page, by its id.
fn words(id: &str) -> (&'static str, &'static str) {
    match id {
        "context" => ("Context", "How full the conversation's context is, and when it's summarized."),
        "pause-at" => ("Pause At", "How much of the plan this bot or session can use before it pauses."),
        "wake-ups" => ("Wake-ups & Watches", "Its wake-ups and watches."),
        "outputs" => ("Outputs", "The images and files it made."),
        "pictures" => ("Pictures", "The pictures shown in the conversation."),
        "sessions" => ("Sessions", "The sessions it started, at work and finished."),
        "subagents" => ("Subagents", "Its subagents at work and done."),
        "side-chats" => ("Side chats", "Its side chats."),
        _ => ("Processes", "Commands it left running."),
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
