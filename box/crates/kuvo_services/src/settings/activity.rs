//! The activity card's sections: which ones the card over a conversation shows. Kept by the box,
//! so every app reading this computer shows the same card, and changed from the card or Settings.
use std::{collections::BTreeMap, io, path::Path};

use serde_json::{Value, json};

use super::kit::group;

/// Where the choices are kept, under the box's home.
pub(super) const FILE: &str = "box/activity-card.json";

/// A section of the card, in the order the card draws them, and whether it shows before any
/// choice: what's live, and Outputs.
pub(super) struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub line: &'static str,
    pub shown: bool,
}

pub(super) const SECTIONS: [Section; 7] = [
    Section { id: "context", title: "Context", line: "How full the conversation's context is, and when it's summarized.", shown: true },
    Section { id: "wake-ups", title: "Wake-ups & Watches", line: "Its wake-ups and watches.", shown: true },
    Section { id: "outputs", title: "Outputs", line: "The images and files it made.", shown: true },
    Section { id: "sessions", title: "Sessions", line: "The sessions it started, at work and finished.", shown: true },
    Section { id: "subagents", title: "Subagents", line: "Its subagents at work and done.", shown: true },
    Section { id: "side-chats", title: "Side chats", line: "Its side chats.", shown: false },
    Section { id: "processes", title: "Processes", line: "Commands it left running.", shown: true },
];

/// A row's id on the page, for a section's id.
const PREFIX: &str = "activity-";

/// The choices made: a section's id, and whether it shows. A section never chosen is left out.
fn read(home: &Path) -> BTreeMap<String, bool> {
    std::fs::read(home.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, Value>>(&bytes).ok())
        .map(|kept| {
            kept.into_iter()
                .filter(|(id, _)| SECTIONS.iter().any(|section| section.id == id))
                .filter_map(|(id, shown)| shown.as_bool().map(|shown| (id, shown)))
                .collect()
        })
        .unwrap_or_default()
}

/// The page's group: one switch a section.
pub(super) fn rows(home: &Path) -> Value {
    let kept = read(home);
    let rows = SECTIONS
        .iter()
        .map(|section| {
            json!({
                "id": format!("{PREFIX}{}", section.id), "title": section.title, "line": section.line,
                "kind": "switch", "value": kept.get(section.id).copied().unwrap_or(section.shown), "can": true,
            })
        })
        .collect();
    let mut card = group("activity-card", rows);
    card["title"] = json!("Activity Card");
    card["note"] = json!("What the card over a conversation shows.");
    card
}

/// Whether `row` is one of the card's switches.
pub(super) fn is_row(row: &Value) -> bool {
    row["id"].as_str().is_some_and(|id| id.starts_with(PREFIX))
}

/// Keeps a section's switch (the value is already checked to be true or false).
pub(super) fn change(home: &Path, row: &Value, shown: bool) -> io::Result<()> {
    let Some(id) = row["id"].as_str().and_then(|id| id.strip_prefix(PREFIX)) else {
        return Ok(());
    };
    let mut kept = read(home);
    kept.insert(id.to_owned(), shown);
    kuvo_store::files::write_secret(&home.join(FILE), &serde_json::to_vec(&kept).expect("choices"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_sections_and_outputs_show_until_chosen_and_a_choice_is_kept_alone() {
        let home = tempfile::tempdir().unwrap();
        let shown = |home: &Path| -> Vec<(String, bool)> {
            rows(home)["rows"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap().to_owned(), row["value"] == true)).collect()
        };
        let before = shown(home.path());
        assert_eq!(before.iter().filter(|(_, on)| !on).map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["activity-side-chats"]);
        change(home.path(), &json!({"id": "activity-side-chats"}), true).unwrap();
        change(home.path(), &json!({"id": "activity-outputs"}), false).unwrap();
        let after = shown(home.path());
        assert!(after.contains(&("activity-side-chats".into(), true)) && after.contains(&("activity-outputs".into(), false)));
        assert!(after.contains(&("activity-context".into(), true)), "a section not chosen keeps its default");
        // A file this box can't read, or a section it doesn't know: the defaults, the rest kept.
        std::fs::write(home.path().join(FILE), r#"{"gone": false, "sessions": "no", "processes": false}"#).unwrap();
        let odd = shown(home.path());
        assert!(odd.contains(&("activity-sessions".into(), true)) && odd.contains(&("activity-processes".into(), false)));
    }
}
