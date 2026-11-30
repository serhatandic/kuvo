//! The activity card's sections on the Conversations page: which ones the card over a conversation
//! shows, a switch a section. Kept with the setup's display settings, so every computer in the
//! setup (and every app reading any of them) shows the same card.
use kuvo_setup::activity_card::SECTIONS;
use kuvo_server::Refusal;
use serde_json::{Value, json};

use super::kit::group;

/// Each section's title and line on the page, by its id.
fn words(id: &str) -> (&'static str, &'static str) {
    match id {
        "context" => ("Context", "How full the conversation's context is, and when it's summarized."),
        "wake-ups" => ("Wake-ups & Watches", "Its wake-ups and watches."),
        "outputs" => ("Outputs", "The images and files it made."),
        "pictures" => ("Pictures", "The pictures shown in the conversation."),
        "sessions" => ("Sessions", "The sessions it started, at work and finished."),
        "subagents" => ("Subagents", "Its subagents at work and done."),
        "side-chats" => ("Side chats", "Its side chats."),
        _ => ("Processes", "Commands it left running."),
    }
}

/// A row's id on the page, for a section's id.
const PREFIX: &str = "activity-";

/// The page's group: one switch a section, as kept (a section never chosen: its default).
pub(super) fn rows(usage: &crate::usage::settings::Service) -> Value {
    let kept = usage.activity_card();
    let rows = SECTIONS
        .iter()
        .map(|(id, shown)| {
            let (title, line) = words(id);
            json!({
                "id": format!("{PREFIX}{id}"), "title": title, "line": line, "kind": "switch",
                "value": kept.get(*id).and_then(Value::as_bool).unwrap_or(*shown), "can": true,
            })
        })
        .collect();
    let mut card = group("activity-card", rows);
    card["title"] = json!("Activity Card");
    card["note"] = json!("What the card over a conversation shows, on all your computers.");
    card
}

/// Whether `row` is one of the card's switches.
pub(super) fn is_row(row: &Value) -> bool {
    row["id"].as_str().is_some_and(|id| id.starts_with(PREFIX))
}

/// Keeps a section's switch (the value is already checked to be true or false), with the others
/// as they're kept.
pub(super) async fn change(usage: &crate::usage::settings::Service, row: &Value, shown: bool) -> Result<(), Refusal> {
    let Some(id) = row["id"].as_str().and_then(|id| id.strip_prefix(PREFIX)) else {
        return Ok(());
    };
    let mut chosen = usage.activity_card();
    chosen.insert(id.to_owned(), json!(shown));
    usage.set_activity_card(chosen).await
}
