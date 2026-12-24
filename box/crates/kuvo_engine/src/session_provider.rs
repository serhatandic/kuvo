//! The provider mark a session is shown with, resolved on its owning computer.
use serde_json::Value;

fn canonical_provider(provider: &str) -> Option<&'static str> {
    let base = provider.split('@').next().unwrap_or(provider).trim().to_ascii_lowercase();
    let canonical = match base.as_str() {
        "anthropic" | "claude" | "claude-code" => "claude",
        "openai" | "chatgpt" | "codex" | "codex-cli" => "codex",
        "antigravity" | "antigravity-cli" => "antigravity",
        "grok build" => "cursor",
        "xai" | "grok" | "grok-cli" => "grok",
        "github-copilot" | "copilot" => "copilot",
        "ollama-cloud" | "ollama" => "ollama",
        "opencode-go" | "opencode-agent" | "opencode" => "opencode",
        "zai-coding-plan" | "zhipuai" | "zhipuai-coding-plan" | "zai" => "zai",
        other => other,
    };
    let canonical = match canonical {
        "google-vertex-anthropic" => "google-vertex",
        "azure-cognitive-services" => "azure",
        "alibaba-cn" => "alibaba",
        "alibaba-coding-plan" => "alibaba",
        "alibaba-coding-plan-cn" => "alibaba",
        "alibaba-token-plan" => "alibaba",
        "alibaba-token-plan-cn" => "alibaba",
        "minimax-cn" => "minimax",
        "minimax-coding-plan" => "minimax",
        "minimax-cn-coding-plan" => "minimax",
        "moonshotai-cn" => "moonshotai",
        "kimi-code-plan-global" => "moonshotai",
        "kimi-code-plan-cn" => "moonshotai",
        "xiaomi-token-plan-ams" => "xiaomi",
        "xiaomi-token-plan-cn" => "xiaomi",
        "xiaomi-token-plan-sgp" => "xiaomi",
        "cloudflare-ai-gateway" => "cloudflare-workers-ai",
        "perplexity-agent" => "perplexity",
        "siliconflow-cn" => "siliconflow",
        "stepfun-ai" => "stepfun",
        "stepfun-step-plan" => "stepfun",
        "stepfun-ai-step-plan" => "stepfun",
        "volcengine-coding-plan" => "volcengine",
        "gemini" => "google",
        "gemini-cli" => "google",
        other => other,
    };
    const KNOWN: &[&str] = &[
        "antigravity",
        "claude",
        "codex",
        "copilot",
        "cursor",
        "grok",
        "ollama",
        "opencode",
        "openrouter",
        "zai",
        "ai21",
        "alibaba",
        "amazon-bedrock",
        "amd",
        "anthropic",
        "arcee",
        "azure",
        "baseten",
        "cerebras",
        "cloudflare-workers-ai",
        "cohere",
        "databricks",
        "deepinfra",
        "deepseek",
        "digitalocean",
        "fireworks-ai",
        "friendli",
        "github-copilot",
        "gitlab",
        "google",
        "google-vertex",
        "groq",
        "helicone",
        "huggingface",
        "inception",
        "io-net",
        "kilo",
        "liquid",
        "llmgateway",
        "lmstudio",
        "meta",
        "minimax",
        "mistral",
        "modal",
        "moonshotai",
        "nebius",
        "neon",
        "novita-ai",
        "nvidia",
        "oci",
        "ollama-cloud",
        "openai",
        "ovhcloud",
        "perplexity",
        "poe",
        "scaleway",
        "siliconflow",
        "snowflake-cortex",
        "stepfun",
        "togetherai",
        "venice",
        "vercel",
        "volcengine",
        "wandb",
        "watsonx",
        "xai",
        "xiaomi",
    ];
    KNOWN.iter().copied().find(|key| *key == canonical)
}

fn infer_provider_from_model_id(model_id: &str) -> Option<&'static str> {
    let trimmed = model_id.trim();
    if let Some((prefix, rest)) = trimmed.split_once('/') {
        if let Some(service) = canonical_provider(prefix) {
            return Some(service);
        }
        return infer_provider_from_model_id(rest);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("claude") {
        Some("claude")
    } else if lower.starts_with("gpt")
        || lower.starts_with("chatgpt")
        || lower.starts_with("codex")
        || matches!(lower.as_str(), "o1" | "o3" | "o4")
        || lower.starts_with("o1-")
        || lower.starts_with("o3-")
        || lower.starts_with("o4-")
    {
        Some("codex")
    } else if lower.starts_with("antigravity") {
        Some("antigravity")
    } else if lower.starts_with("gemini") {
        Some("google")
    } else if lower.starts_with("grok") {
        Some("grok")
    } else if lower.starts_with("cursor") || lower.starts_with("composer") {
        Some("cursor")
    } else if lower.starts_with("deepseek") {
        Some("deepseek")
    } else if lower.starts_with("mistral") || lower.starts_with("codestral") || lower.starts_with("devstral") {
        Some("mistral")
    } else if lower.starts_with("llama") {
        Some("meta")
    } else if lower.starts_with("qwen") {
        Some("alibaba")
    } else if lower.starts_with("kimi") || lower.starts_with("moonshot") {
        Some("moonshotai")
    } else if lower.starts_with("glm") {
        Some("zai")
    } else if lower.starts_with("minimax") {
        Some("minimax")
    } else {
        None
    }
}

fn infer_provider_from_account(account: &str) -> Option<&'static str> {
    let head = account.split('·').next().unwrap_or(account).trim();
    if let Some(service) = canonical_provider(head) {
        return Some(service);
    }
    let lower = head.to_ascii_lowercase();
    if lower.contains("claude") || lower.contains("anthropic") {
        Some("claude")
    } else if lower.contains("codex") || lower.contains("chatgpt") || lower.contains("openai") {
        Some("codex")
    } else if lower.contains("antigravity") {
        Some("antigravity")
    } else if lower.contains("gemini") || lower.contains("google") {
        Some("google")
    } else if lower.contains("grok build") || lower.contains("cursor") {
        Some("cursor")
    } else if lower.contains("grok") || lower.contains("xai") {
        Some("grok")
    } else if lower.contains("copilot") {
        Some("copilot")
    } else if lower.contains("opencode") {
        Some("opencode")
    } else if lower.contains("openrouter") {
        Some("openrouter")
    } else if lower.contains("ollama") {
        Some("ollama")
    } else if lower.contains("z.ai") || lower.contains("zhipu") {
        Some("zai")
    } else {
        None
    }
}

/// Resolves the canonical provider/service key for a session from its explicit provider id, model id,
/// or account label, returning only keys that map to a known mark.
pub fn resolve_session_provider(
    provider_id: Option<&str>,
    model_id: Option<&str>,
    account: Option<&str>,
) -> Option<String> {
    if let Some(provider) = provider_id
        && let Some(service) = canonical_provider(provider)
    {
        return Some(service.to_owned());
    }
    if let Some(model) = model_id
        && let Some(service) = infer_provider_from_model_id(model)
    {
        return Some(service.to_owned());
    }
    if let Some(account) = account
        && let Some(service) = infer_provider_from_account(account)
    {
        return Some(service.to_owned());
    }
    None
}

/// COMPAT(2027-03-11): Session inventory's saved model, including legacy Auto selections.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub fn model_provider(model: &Value) -> Option<String> {
    resolve_session_provider(model["providerID"].as_str(), model["id"].as_str(), None)
}

/// Kept account names for inventory rows whose provider/model does not identify a known mark.
pub fn kept_account_names(home: &std::path::Path) -> std::collections::BTreeMap<String, String> {
    crate::models::kept::account_names(home)
}

/// A work row may also name the model its subagent actually ran on.
pub fn work_provider(work: &Value) -> Option<String> {
    work["ranOn"].as_str().and_then(infer_provider_from_model_id).map(str::to_owned)
        .or_else(|| work["requestedModel"].as_str().and_then(infer_provider_from_model_id).map(str::to_owned))
        .or_else(|| model_provider(&work["model"]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_marks_resolve_the_known_maker_and_legacy_model() {
        for (provider, model, expected) in [
            ("claude-code@work", "opus", "claude"),
            ("codex-cli", "gpt-test", "codex"),
            ("antigravity-cli", "gemini-3", "antigravity"),
            ("grok-cli", "grok-4", "grok"),
            ("cursor", "composer", "cursor"),
            ("opencode-agent", "default", "opencode"),
            ("auto", "google/gemini-3-pro", "google"),
            ("unknown", "gpt-5.4", "codex"),
        ] {
            assert_eq!(model_provider(&json!({"providerID":provider,"id":model})).as_deref(), Some(expected));
        }
        assert_eq!(resolve_session_provider(None, None, Some("Codex · Work")).as_deref(), Some("codex"));
        assert_eq!(model_provider(&json!({"providerID":"unknown","id":"unknown"})), None);
        assert_eq!(work_provider(&json!({"model":{"providerID":"codex-cli","id":"gpt-test"},"requestedModel":"claude-sonnet"})).as_deref(), Some("claude"));
        assert_eq!(work_provider(&json!({"model":{"providerID":"codex-cli","id":"gpt-test"},"ranOn":"grok-4","requestedModel":"claude-sonnet"})).as_deref(), Some("grok"));
    }
}
