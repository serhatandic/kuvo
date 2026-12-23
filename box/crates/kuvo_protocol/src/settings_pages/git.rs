//! Git's page: how a session's own branch starts, and the instructions added when a commit message
//! or a pull request is written; each kept in the box's settings (`kuvo/config`).

use serde_json::{Value, json};

use super::{page as made, titled};

/// One of the page's rows, and where in `kuvo/config` it's kept.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub id: &'static str,
    /// Its key in `kuvo/config`.
    pub key: &'static str,
    group: &'static str,
    /// Its group's heading where the row is written full width under it (instructions).
    heading: Option<&'static str>,
    title: &'static str,
    line: &'static str,
    placeholder: &'static str,
}

pub const ROWS: [Row; 3] = [
    Row {
        id: "branch-prefix",
        key: "branch_prefix",
        group: "branches",
        heading: None,
        title: "Branch prefix",
        line: "How a session’s own branch in a worktree starts.",
        placeholder: "None",
    },
    Row {
        id: "commit-instructions",
        key: "commit_instructions",
        group: "commit-messages",
        heading: Some("Commit Instructions"),
        title: "Commit instructions",
        line: "Added when Suggest a Message in Changes asks the model for one.",
        placeholder: "For example: Start with the area changed, like “ui: …”, and never mention tickets.",
    },
    Row {
        id: "pull-request-instructions",
        key: "pull_request_instructions",
        group: "pull-requests",
        heading: Some("Pull Request Instructions"),
        title: "Pull request instructions",
        line: "Added when Create Pull Request writes the title and description.",
        placeholder: "For example: Add a Testing section, and link the issue if the branch names one.",
    },
];

/// The branch prefix where none is set.
pub const DEFAULT_PREFIX: &str = "kuvo/";

/// A branch prefix as git takes it: no spaces, control characters or what a ref can't hold, and
/// not starting with `-`, `/` or `.`.
pub fn clean_prefix(raw: &str) -> String {
    let mut result = String::new();
    for ch in raw.chars() {
        if ch.is_whitespace() || ch.is_ascii_control() || matches!(ch, '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\u{feff}') {
            continue;
        }
        if result.is_empty() && matches!(ch, '-' | '/' | '.') || ch == '.' && result.ends_with('.') {
            continue;
        }
        result.push(ch);
    }
    result
}

/// A row's value as kept (`value`, from `kuvo/config`): a prefix cleaned, instructions trimmed.
pub fn value(row: &Row, value: Option<&Value>) -> String {
    match value.and_then(Value::as_str) {
        Some(text) if row.key == "branch_prefix" => clean_prefix(text),
        Some(text) => text.trim().to_owned(),
        None if row.key == "branch_prefix" => DEFAULT_PREFIX.into(),
        None => String::new(),
    }
}

/// Git's page, from the box's settings (`kuvo/config`).
pub fn page(config: &Value) -> Value {
    let groups = ROWS
        .iter()
        .map(|def| {
            let kept = config.get(def.key);
            let can = if kept.is_none_or(Value::is_string) { json!(true) } else { json!({ "why": "This value is set in the settings file as something other than text, so it can’t be changed here." }) };
            let mut row = json!({ "id": def.id, "title": def.title, "placeholder": def.placeholder, "kind": "text", "value": value(def, kept), "can": can });
            match def.heading {
                Some(heading) => {
                    row["lines"] = json!({ "min": 5, "max": 12 });
                    let mut group = titled(def.group, heading, vec![row]);
                    group["note"] = json!(def.line);
                    group
                }
                None => {
                    row["line"] = json!(def.line);
                    titled(def.group, "Branches", vec![row])
                }
            }
        })
        .collect();
    made("git", "Git", groups)
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("branch-prefix", None),
    super::marks::asks("commit-instructions", None),
    super::marks::asks("pull-request-instructions", None),
];
