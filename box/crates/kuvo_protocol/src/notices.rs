//! Destinations of the notice history (PROTOCOL.md, "Notifications").

/// Conversation news belongs to system notifications, not the bell. This includes deliberately
/// sent agent reports, which still use the same system delivery and rate limits.
pub fn system_only(category: &str) -> bool {
    matches!(category, "finished" | "report" | "message")
}
