//! Instructions for Every Session: one text, given to every coding agent as a session starts; the
//! setup's where the computer is in one, else its own.

use serde_json::{Value, json};

use super::{page as made, titled};

/// The page: the text kept (`text`), and whether it's the setup's, for all its computers.
pub fn page(text: &str, setup_wide: bool) -> Value {
    let note = if setup_wide { "Given to every coding agent as a session starts." } else { "Given to every coding agent as a session starts on this computer." };
    let mut card = titled("instructions", "Instructions for Every Session", vec![json!({
        "id": "instructions", "title": "", "kind": "text", "value": text, "lines": { "min": 4, "max": 16 },
        "placeholder": "Answer in Turkish. Use pnpm, never npm.", "can": true,
    })]);
    card["note"] = json!(note);
    made("instructions", "Instructions for Every Session", vec![card])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::asks("instructions", None),
];
