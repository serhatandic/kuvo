//! Reading a conversation's rows all at once, for what's looked for in it.

use serde_json::Value;

/// Which of a conversation's rows a scan reads, by their positions.
#[derive(Clone, Debug)]
pub enum Scanned {
    All,
    After(i64),
    /// These stretches, each from its first row to its last.
    Only(Vec<(i64, i64)>),
}

/// What reads a conversation's rows as they're found, on several threads at once and in no order.
pub trait MessageScan: Send + Sync {
    /// Whether the row kept as `body` is to be read.
    fn wants(&self, position: i64, body: &[u8]) -> bool;
    /// One it wanted, as a page of the conversation has it.
    fn take(&self, position: i64, row: Value);
    /// Nobody waits for it any more.
    fn stopped(&self) -> bool;
}
