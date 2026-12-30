//! A session's menu (`kuvo/sessions/:id/actions`): what can be done to it now, in the box's words.

use serde_json::{Value, json};

/// The part of a conversation a menu deletion must recheck at the agent.
/// The active turn and the last input identify work even as output streams.
#[derive(Default, PartialEq, serde::Serialize)]
pub struct Work {
    pub turn: Option<String>,
    pub user: Option<String>,
    pub line: Vec<Pending>,
}

#[derive(PartialEq, serde::Serialize)]
pub struct Pending {
    pub id: String,
    pub revision: u32,
    pub compaction: bool,
}

impl Work {
    /// A summary request must invalidate a stale confirmation too, but isn't a new message.
    pub fn messages(&self) -> impl Iterator<Item = &str> {
        self.line.iter().filter(|item| !item.compaction).map(|item| item.id.as_str())
    }
}

pub struct Read {
    pub created: u64,
    pub used: u64,
    pub title: String,
    pub work: Work,
}

/// How the session stands, as its menu goes by it: archived (and by the engine itself, which can't
/// be undone here), pinned, and whether it can move into a project now.
#[derive(Clone, Copy, Debug, Default)]
pub struct Standing {
    pub archived: bool,
    pub archived_by_engine: bool,
    pub pinned: bool,
    pub can_move: bool,
}

pub const UNDO: &str = "This can’t be undone.";

pub const DELETE_CHANGED: &str = "This session changed since you opened Delete.";

/// Explain a fresh Delete question from the two readings we already have.
/// A later activity time alone doesn't say whether someone wrote a message.
pub fn delete_change(before: Option<&Value>, after: Option<&Value>, kept: bool) -> Option<&'static str> {
    let (before, after) = (before?, after?);
    let old = &before["confirm"];
    let new = &after["confirm"];
    Some(if let (Some(was), Some(now)) = (before["sides"].as_object(), after["sides"].as_object())
        && now.keys().any(|id| !was.contains_key(id))
    {
        "A side chat was added."
    } else if after["waiting"].as_u64().unwrap_or_default() > before["waiting"].as_u64().unwrap_or_default() {
        // A standby list doesn't say what was already waiting.
        if kept { "A message is waiting." } else { "A message was added." }
    } else if old["title"] != new["title"] {
        "This session was renamed."
    } else if !kept && old["named"] != new["named"] {
        "The worktree changed."
    } else if before["used"].is_number() && after.get("used") == Some(&Value::Null) {
        if kept { "This session is at work." } else { "Work started on this session." }
    } else {
        DELETE_CHANGED
    })
}

pub fn delete_title(title: &str) -> String {
    let name = if title.is_empty() { "New Session" } else { title };
    format!("Delete “{name}”?")
}

/// The owner may add consequences to this question, including files it would
/// delete. A preview from a list can never authorize that deletion.
pub fn delete_question(title: &str) -> Value {
    json!({"title": delete_title(title), "label": "Delete", "message": UNDO})
}

/// Its actions, in order, Delete last with `confirm` (its question, in the box's words).
pub fn actions(standing: Standing, confirm: Value) -> Vec<Value> {
    let mut menu = Vec::new();
    if standing.archived {
        if !standing.archived_by_engine {
            menu.push(json!({ "id": "unarchive", "label": "Unarchive" }));
        }
    } else {
        menu.push(if standing.pinned { json!({ "id": "unpin", "label": "Unpin" }) } else { json!({ "id": "pin", "label": "Pin" }) });
        menu.push(json!({ "id": "rename", "label": "Rename" }));
        if standing.can_move {
            menu.push(json!({ "id": "move", "label": "Move to Project…" }));
        }
        menu.push(json!({ "id": "archive", "label": "Archive" }));
    }
    menu.push(json!({ "id": "delete", "label": "Delete", "destructive": true, "confirm": confirm }));
    menu
}
