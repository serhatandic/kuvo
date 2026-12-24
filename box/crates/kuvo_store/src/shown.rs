//! What of a step's parts shows in a conversation's flow. (The app's stand-in reads this file too,
//! with `turn_words`.)

use serde_json::Value;

use super::own_tools::own;

/// Whether a part holds no words.
pub fn blank(text: &Value) -> bool {
    text.as_str().is_none_or(|text| text.trim().is_empty())
}

/// A file shown to you in the conversation's flow, not as a step (a completed `show_file`).
pub fn shown_in_flow(part: &Value) -> bool {
    own(part["name"].as_str().unwrap_or_default(), "show_file")
        && part["state"]["status"] == "completed"
        && part["state"]["input"]["path"].as_str().and_then(|path| path.rsplit('/').next()).is_some_and(|name| !name.is_empty())
}
