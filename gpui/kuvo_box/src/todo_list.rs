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
    /// Activity's count.
    pub count: String,
    /// The rows the dock draws (`items[from..to]`), and the line under them.
    pub from: usize,
    pub to: usize,
    #[serde(default)]
    pub more: Option<String>,
    #[serde(rename = "blockedWord")]
    pub blocked_word: String,
    /// The message its transcript row follows.
    pub at: String,
    /// The transcript row's words.
    pub row: String,
    /// What it's called where only its count shows (Activity).
    pub name: String,
    /// The dock's ×, said on it.
    pub dismiss: String,
    /// The lists before it, oldest first, each one row in the transcript at its own `at`.
    #[serde(default)]
    pub earlier: Vec<Plan>,
}

impl Plan {
    /// The dock's rows, as the box picked them.
    pub fn docked(&self) -> &[Item] {
        let to = self.to.min(self.items.len());
        &self.items[self.from.min(to)..to]
    }
}

/// Reads a page's `plan`; one this client can't read is none, never the page lost over it.
pub(crate) fn readable<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Plan>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}
