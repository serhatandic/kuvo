//! Destinations of the notice history (PROTOCOL.md, "Notifications").

/// Conversation news belongs to system notifications, not the bell. This includes deliberately
/// sent agent reports, which still use the same system delivery and rate limits.
pub fn system_only(category: &str) -> bool {
    matches!(category, "finished" | "report" | "message")
}

/// Keep a blocked sign-in through the queue's automatic resume window. The
/// account owner withdraws it earlier when the last waiting queue is released.
pub const SIGN_IN_WAIT_MS: i64 = 7 * 24 * 60 * 60_000;
