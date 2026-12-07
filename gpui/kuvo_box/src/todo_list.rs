//! A conversation's to-do list, as its box says it on the newest page (`plan`; PROTOCOL.md, "A
//! conversation's to-do list"): every agent's in one shape, with every word to draw. A client
//! draws it as given, and never reads a tool call for it.

use serde::Deserialize;

/// Where an item stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Pending,
    InProgress,
    Done,
    /// One a newer box names: drawn as pending.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Item {
    pub title: String,
    /// What it says while under way.
    pub active: String,
    pub state: State,
    #[serde(default)]
    pub blocked: bool,
}

/// Where the box says the list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shows {
    /// Over the composer.
    Dock,
    /// One row in the transcript, after the message `at`.
    Row,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Plan {
    /// The list as it stands: what the dock's × names.
    pub id: String,
    pub items: Vec<Item>,
    pub done: usize,
    pub total: usize,
    pub shows: Shows,
    /// Every item is done.
    pub ended: bool,
    /// Its turn ended with items open: the dock offers a ×.
    pub stale: bool,
    /// The dock's header.
    pub title: String,
    /// The sidebar's count ("3/5"), and the line with what it's doing.
    pub short: String,
    pub line: String,
    #[serde(rename = "blockedWord")]
    pub blocked_word: String,
    /// The message its transcript row follows.
    pub at: String,
    /// The transcript row's words.
    pub row: String,
    /// The dock's ×, said on it.
    pub dismiss: String,
    /// The lists before it, oldest first, each one row in the transcript at its own `at`.
    #[serde(default)]
    pub earlier: Vec<Plan>,
}

/// Reads a page's `plan`; one this client can't read is none, never the page lost over it.
pub(crate) fn readable<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Plan>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_plan_with_and_without_beta_61_fields() {
        let without = json!({
            "id": "msg_1/call_1",
            "items": [{ "title": "Step 0", "active": "Doing step 0", "state": "in_progress" }],
            "done": 0,
            "total": 1,
            "shows": "dock",
            "ended": false,
            "stale": false,
            "title": "0 of 1 · Doing step 0",
            "short": "0/1",
            "line": "0/1 · Doing step 0",
            "blockedWord": "(blocked)",
            "at": "msg_1",
            "row": "Plan · 0 of 1 done",
            "dismiss": "Put the list away",
        });
        let a: Plan = serde_json::from_value(without.clone()).expect("plan without beta.61 fields");

        let mut with = without;
        with["count"] = json!("0 of 1");
        with["name"] = json!("Plan");
        with["from"] = json!(0);
        with["to"] = json!(1);
        with["more"] = json!(null);
        let b: Plan = serde_json::from_value(with).expect("plan with beta.61 fields");
        assert_eq!(a, b);
    }
}
