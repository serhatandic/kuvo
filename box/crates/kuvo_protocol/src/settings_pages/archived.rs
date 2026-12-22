//! Archived Sessions' page on the computer they're on: each project's archived sessions to bring
//! back or delete, and Delete All. (The box adds your other computers' to it.)

use serde_json::{Value, json};

use super::{page as made, titled};

/// What it says with no archived session.
pub const EMPTY: &str = "None yet. Archive a session from its menu to put it away.";
/// How a session's last use is said (strftime), in the computer's time zone.
pub const WHEN: &str = "%b %-d, %Y at %-I:%M %p";

/// A project's archived sessions, as `kuvo/sessions/list` groups them (`archivedGroups`).
pub struct Group {
    pub kind: String,
    pub directory: String,
    pub title: Value,
    pub sessions: Vec<Session>,
}

/// An archived session.
pub struct Session {
    pub id: String,
    pub title: Option<String>,
    /// The session as read by `kuvo/sessions/deletes` (`each[id].was`).
    pub was: Value,
    /// When it was last used, in words (`WHEN`).
    pub when: String,
    /// Its menu (`kuvo/sessions/<id>/actions`).
    pub menu: Value,
}

/// The page, from the projects' archived sessions and what deleting them all asks first
/// (`kuvo/sessions/deletes`; none where there are none).
pub fn page(groups: &[Group], delete_all: Option<&Value>) -> Value {
    let held = groups.iter().flat_map(|group| &group.sessions).find_map(|session| session.menu["held"].as_str());
    let mut states = Vec::new();
    let mut cards = Vec::new();
    for group in groups {
        let mut items = Vec::new();
        for session in &group.sessions {
            let was = &session.was;
            let mut actions = Vec::new();
            for action in session.menu["actions"].as_array().into_iter().flatten() {
                let mut item = json!({"id":action["id"],"title":action["label"]});
                if action["destructive"] == true {
                    item["style"] = json!("destructive");
                }
                let confirm = if action["id"] == "delete" { was.get("confirm") } else { action.get("confirm") };
                if let Some(confirm) = confirm {
                    item["confirm"] = json!({"title":confirm["title"],"body":confirm["message"],"button":confirm["label"]});
                }
                if let Some(held) = session.menu["held"].as_str() {
                    item["can"] = json!({"why":held});
                }
                actions.push(item);
            }
            states.push(json!({"id":session.id,"was":was}));
            let title = session.title.as_deref().filter(|s| !s.is_empty()).unwrap_or("New Session");
            items.push(json!({"id":format!("session-{}", session.id),"title":title,"line":session.when,"kind":"actions","value":was,"actions":actions}));
        }
        let project = format!("{}:{}", group.kind, group.directory);
        cards.push(titled(
            &format!("project-{project}"),
            group.title.clone(),
            vec![json!({"id":format!("archived-{project}"),"title":group.title,"kind":"list","items":items,"search":{"placeholder":"Search archived sessions","empty":"No archived session matches “{query}”."}})],
        ));
    }
    let mut action = json!({"id":"delete-all","title":"Delete All…","style":"destructive","can":if let Some(held)=held{json!({"why":held})}else if states.is_empty(){json!({"why":EMPTY})}else{json!(true)}});
    if let Some(all) = delete_all.filter(|_| !states.is_empty()) {
        action["confirm"] = json!({"title":all["title"],"body":all["message"],"button":all["label"]});
    }
    let empty = states.is_empty();
    cards.insert(0, titled("archive-controls", "All Sessions", vec![json!({"id":"delete-all","title":"Archived Sessions","kind":"actions","value":states,"actions":[action]})]));
    let mut page = made("archived", "Archived Sessions", cards);
    if empty {
        page["notes"] = json!([{"words":EMPTY,"tone":"quiet"}]);
    }
    page
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("session-*", Some("unarchive")),
    super::marks::asks("session-*", Some("delete")),
    super::marks::asks("delete-all", Some("delete-all")),
];
