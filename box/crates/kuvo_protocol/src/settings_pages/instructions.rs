//! Instructions: one text, given to every coding agent as a session starts; the
//! setup's where the computer is in one, else its own.

use serde_json::{Value, json};

use super::{page as made, titled};

/// The page: the text kept (`text`).
pub fn page(text: &str) -> Value {
    made("instructions", "Instructions", vec![titled("instructions", "Instructions", vec![json!({
        "id": "instructions", "title": "", "kind": "text", "value": text, "lines": { "min": 4, "max": 16 },
        "placeholder": "What every agent should know, such as how you like commits written.", "can": true,
    })])])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::asks("instructions", None),
];
