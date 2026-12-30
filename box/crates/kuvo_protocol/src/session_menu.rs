//! A session's menu (`kuvo/sessions/:id/actions`): what can be done to it now, in the box's words.

use serde_json::{Value, json};

/// The part of a conversation a menu deletion must recheck at the agent.
/// The active turn and the last input identify work even as output streams.
#[derive(Default, PartialEq, serde::Serialize)]
pub struct Work {
    pub turn: Option<String>,
    pub user: Option<String>,
    pub line: Vec<(String, u32)>,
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
