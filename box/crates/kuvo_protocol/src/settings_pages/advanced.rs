//! Advanced: what helps when something's wrong with the computer, its diagnostics to copy and its logs.

use serde_json::{Value, json};

use super::{page as made, titled};

/// The computer's diagnostics, and why it refused log access (if it did).
pub struct Advanced<'a> {
    pub diagnostics: &'a str,
    pub logs_denied: Option<&'a str>,
}

/// The page.
pub fn page(advanced: &Advanced) -> Value {
    let mut show = json!({ "id": "show", "title": "Show Logs", "busyWords": "Reading logs…" });
    if let Some(why) = advanced.logs_denied {
        show["can"] = json!({ "why": why });
    }
    made("advanced", "Advanced", vec![titled("diagnostics", "When Something’s Wrong", vec![
        json!({ "id": "diagnostics", "title": "Diagnostics", "line": "Versions and what runs here, to send with a problem you report. Never your names, files or sessions.", "kind": "actions",
            "actions": [{ "id": "copy", "title": "Copy", "copies": advanced.diagnostics }] }),
        json!({ "id": "logs-folder", "title": "Logs", "line": "Recent Kuvo logs. Check for private details before sharing.", "kind": "actions", "actions": [show] }),
    ])])
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::never("logs-folder", Some("show"), "Logs can hold private details, so only the person opens them: Settings › this computer › Advanced › Show Logs."),
];
