//! A provider refusal as the agent, queue and conversation read it. The agent
//! can see more than the transcript retains, so save the scope with the error.

use serde_json::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LimitScope {
    Provider,
    Model,
}

pub fn scope(error: &Value) -> Option<LimitScope> {
    use LimitScope::{Model, Provider};

    let kind = error["type"].as_str().unwrap_or_default();
    if matches!(
        kind,
        "provider.auth" | "provider.billing" | "provider.go-access"
    ) {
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
        "provider.go-limit"
        | "provider.chatgpt-limit"
        | "provider.chatgpt-workspace-limit"
        | "provider.free-limit"
        | "provider.usage-limit"
        | "usage_limit_exceeded"
        | "usageLimitExceeded"
        | "limit" => Some(Provider),
        _ if matches!(error["status"].as_u64(), Some(401..=403)) => None,
        "provider.quota" | "provider.budget-limit" => Some(Provider),
        "provider.rate-limit" | "provider.model-budget-limit" | "rate_limit_exceeded" => {
            Some(Model)
        }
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
    let lower = message.to_ascii_lowercase();
    if lower.contains("overloaded") || lower.contains("capacity") {
        return false;
    }
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    for (i, word) in words.iter().enumerate() {
        let rest = &words[i + 1..];
        let after = match *word {
            "ratelimit" | "ratelimited" => return true,
            "rate" if matches!(rest, ["limit" | "limited", ..]) => return true,
            "too" if rest.starts_with(&["many", "requests"]) => return true,
            "usage" if rest.starts_with(&["limit"]) => &rest[1..],
            "quota" => rest,
            _ => continue,
        };
        if matches!(
            after,
            ["reached" | "exceeded" | "exhausted", ..]
                | ["was", "reached" | "exceeded" | "exhausted", ..]
                | ["has", "been", "reached" | "exceeded" | "exhausted", ..]
        ) {
            return true;
        }
        let mut before = &words[..i];
        if let [prefix @ .., "current" | "weekly" | "daily" | "monthly"] = before {
            before = prefix;
        }
        if let [prefix @ .., "its" | "your" | "the"] = before {
            before = prefix;
        }
        if matches!(before, [.., "hit" | "reached" | "exceeded" | "exhausted"]) {
            return true;
        }
    }
    false
}
