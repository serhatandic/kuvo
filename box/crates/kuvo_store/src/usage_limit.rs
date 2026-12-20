//! A provider refusal as the agent, queue and conversation read it. The agent
//! can see more than the transcript retains, so save the scope with the error.

use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LimitScope {
    Provider,
    Model,
}

pub fn scope(error: &Value) -> Option<LimitScope> {
    use LimitScope::{Model, Provider};

    let kind = error["type"].as_str().unwrap_or_default();
    if matches!(kind, "provider.auth" | "provider.billing" | "provider.go-access") {
        return None;
    }
    match error["limit"]["scope"].as_str() {
        Some("provider") => return Some(Provider),
        Some("model") => return Some(Model),
        _ => {}
    }
    // Subscription allowances can arrive with HTTP 402. A typed usage
    // limit takes precedence over that generic payment status.
    match kind {
        "provider.go-limit" | "provider.chatgpt-limit" | "provider.chatgpt-workspace-limit"
        | "provider.free-limit" | "provider.usage-limit" | "usage_limit_exceeded"
        | "usageLimitExceeded" | "limit" => Some(Provider),
        _ if matches!(error["status"].as_u64(), Some(401..=403)) => None,
        "provider.quota" | "provider.budget-limit" => Some(Provider),
        "provider.rate-limit" | "provider.model-budget-limit" | "rate_limit_exceeded" => Some(Model),
        "" | "unknown" | "provider.unknown" | "provider.error" | "api_error" | "error" => {
            let message = error["message"].as_str().unwrap_or_default();
            if error["status"] == 429 {
                Some(Model)
            } else {
                limit_reached(message).then_some(Provider)
            }
        }
        _ => None,
    }
}

/// Only an untyped error needs its words checked. A context limit, a
/// reference to a quota or a suggestion to retry later alone isn't evidence.
pub fn limit_reached(message: &str) -> bool {
    static USAGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:rate[ _-]?limit(?:ed| exceeded| reached)?|too many requests|",
            r"(?:usage limit|quota) (?:was |has been )?(?:reached|exceeded|exhausted)|",
            r"(?:hit|reached|exceeded|exhausted) (?:its |your |the )?(?:current |weekly |daily |monthly )?(?:usage limit|quota))\b",
        )).unwrap()
    });
    let lower = message.to_ascii_lowercase();
    !lower.contains("overloaded") && !lower.contains("capacity") && USAGE.is_match(message)
}
