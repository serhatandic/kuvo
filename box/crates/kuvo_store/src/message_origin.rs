//! Shared text markers for messages Kuvo writes or passes on, including those without metadata.

/// Wake occurrence prefix shared by the command runner and the conversation inbox.
pub const BACKGROUND_COMMAND: &str = "background-command:";

const AUTOMATED: &[&str] = &[
    "[Message from ",
    "[Wake-up]",
    "[Work from ",
    "[Session ",
    "[Not now]",
    "[Limit reset]",
    "[The user answered]",
];

/// Whether the text begins like a message written or passed on by Kuvo.
pub fn has_automated_opening(text: &str) -> bool {
    AUTOMATED.iter().any(|opening| text.starts_with(opening))
}

/// A proven self-edit has no deadline. Older deferred watches did not
/// distinguish self-edits from a model verdict, so keep those quiet too.
pub fn routine_deadline(kuvo: &serde_json::Value) -> Option<u64> {
    let at = kuvo.get("routineAt")?.as_u64()?;
    if kuvo["routineDeferred"] == true {
        if let Some(until) = kuvo["routineDeferredUntil"].as_u64() {
            return Some(until);
        }
        if kuvo.pointer("/wake/occurrence").and_then(serde_json::Value::as_str)
            .is_some_and(|id| id.starts_with("watch:"))
        {
            return None;
        }
    }
    Some(at)
}

/// A fixed window, not a debounce: continuous news cannot postpone a turn indefinitely.
pub fn routine_at() -> u64 {
    // A fixture clock for the process-level scenarios, whose waits predate gathering.
    // The real resident always uses the same 45-second window.
    let gather = if std::env::var_os("KUVO_TEST_VAULT_STORE").as_deref()
        == Some(std::ffi::OsStr::new("1"))
    {
        std::env::var("KUVO_TEST_ROUTINE_GATHER_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(45_000)
    } else {
        45_000
    };
    crate::now_ms_u64().saturating_add(gather)
}
