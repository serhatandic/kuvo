//! A file Kuvo keeps on a computer that can't be read any more: said once, on one card in place of
//! all that's read from it, in plain words, with what helps. (What's wrong in it, as the one who
//! reads files says it, is in the log.)
use serde_json::{Value, json};

/// The settings file's card, by id: the same on every page read from it.
pub const SETTINGS: &str = "settings-unread";
/// Reads the page again (the client does; nothing changes).
pub const AGAIN: &str = "read-again";

pub struct Damaged<'a> {
    pub id: &'a str,
    /// What can't be read, as a sentence.
    pub title: String,
    /// What happens until it can.
    pub until: &'a str,
    /// Where it is, as a person writes it.
    pub file: &'a str,
    /// Its address, for the app on the computer itself. None: it's only named.
    pub opens: Option<String>,
}

/// The settings file, on the computer called `computer` in a sentence ("this Mac").
pub fn settings<'a>(computer: &str, file: &'a str, opens: Option<String>) -> Damaged<'a> {
    Damaged { id: SETTINGS, title: format!("The settings kept on {computer} can’t be read"), until: "New sessions can’t start until the file is put right.", file, opens }
}

pub fn card(damaged: &Damaged) -> Value {
    let mut actions = Vec::new();
    if let Some(opens) = &damaged.opens {
        actions.push(json!({ "id": "show-file", "title": "Show File", "opens": opens }));
    }
    actions.push(json!({ "id": AGAIN, "title": "Try Again" }));
    let line = if damaged.opens.is_some() { damaged.until.to_owned() } else { format!("{} It’s {}.", damaged.until, damaged.file) };
    let mut card = super::untitled(damaged.id, vec![json!({ "id": damaged.id, "title": damaged.title, "line": line, "kind": "actions", "tone": "warning", "actions": actions })]);
    card["apart"] = json!(true);
    card
}
